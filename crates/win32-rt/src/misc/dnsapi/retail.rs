//! Retail x64 `dnsapi.dll` UTF-8 and DNS label transformation exports:
//! `DnsValidateUtf8Byte`, `DnsUtf8ToUnicode`, `DnsUnicodeToUtf8`, and
//! `DnsDowncaseDnsNameLabel`.
//!
//! ABI and behavior evidence verified read-only via `llvm-objdump -p` and
//! `llvm-objdump -d --no-show-raw-insn` against the Microsoft symbol server
//! x64 `dnsapi.dll` reference:
//! - `DnsValidateUtf8Byte` (ord 245, RVA `0x948c0` -> `0x180080ad0`):
//!   `DWORD WINAPI DnsValidateUtf8Byte(BYTE chData, PDWORD pdwTrailCount)`.
//!   Validates UTF-8 lead/trail byte transitions via high-bit masks without
//!   modifying `LastError`, returning `ERROR_SUCCESS` (`0`) or
//!   `ERROR_INVALID_DATA` (`13`).
//! - `DnsUtf8ToUnicode` (ord 235, RVA `0x94790`):
//!   `DWORD WINAPI DnsUtf8ToUnicode(PCSTR pchUtf8, DWORD dwUtf8Length,
//!   PWSTR pwUnicode, DWORD dwUnicodeLength)`.
//!   Forwards directly to `MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS,
//!   pchUtf8, (int)dwUtf8Length, pwUnicode, (int)dwUnicodeLength)`.
//! - `DnsUnicodeToUtf8` (ord 228, RVA `0x94780` -> `0x180057c64`):
//!   `DWORD WINAPI DnsUnicodeToUtf8(PCWSTR pwUnicode, DWORD dwUnicodeLength,
//!   PSTR pchUtf8, DWORD dwUtf8Length)`.
//!   Forwards directly to `WideCharToMultiByte(CP_UTF8, 0, pwUnicode,
//!   (int)dwUnicodeLength, pchUtf8, (int)dwUtf8Length, NULL, NULL)`.
//! - `DnsDowncaseDnsNameLabel` (ord 72, RVA `0x943d0` -> `0x1800b0e28`,
//!   class table `0x1800e0e80`, invariant Unicode downcase helper `0x18006a740`):
//!   `DWORD WINAPI DnsDowncaseDnsNameLabel(PSTR pchResult, PCSTR pchLabel,
//!   DWORD cchLabel, DWORD dwFlags)`.
//!   Validates `1 <= cchLabel <= 63`, downcases ASCII `A-Z` in-place, enforces
//!   `dwFlags` (`0` RFC-only, `1` non-RFC underscore, `2` multibyte UTF-8, `3`
//!   all names), lowercases UTF-8 labels through `MultiByteToWideChar` ->
//!   `LCMapStringW(LOCALE_INVARIANT, LCMAP_LOWERCASE)` -> `DnsUnicodeToUtf8`
//!   within the 63-byte DNS label cap, NUL-terminates `pchResult`, and returns
//!   `0` for pure-ASCII success, `1..=63` (resulting UTF-8 byte length) for
//!   UTF-8 success, or `u32::MAX` (`-1`) on error.
//!
//! Scope and limitations:
//! - Strictly offline and guest-local: zero network, host, or resolver access.
//! - `DnsRelationalCompare_UTF8` and `DnsRelationalCompare_W` from
//!   `db/wine12_exports.tsv` are absent from the retail x64 `dnsapi.dll`
//!   export table and remain withheld.

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::{LCMapStringW, MultiByteToWideChar, WideCharToMultiByte};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::teb::set_last_error;
use crate::types::err::{ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::types::DWORD;

const CP_UTF8: u32 = 65001;
const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
const LOCALE_INVARIANT: u32 = 0x0000_007f;
const LCMAP_LOWERCASE: u32 = 0x0000_0100;

const DNS_MAX_LABEL_LENGTH: usize = 63;
const DNS_DOWNCASE_ERROR: DWORD = u32::MAX;

const DNS_ALLOW_MULTIBYTE_NAMES: DWORD = 2;
const DNS_ALLOW_ALL_NAMES: DWORD = 3;

// Internal character-class observation bits matching `0x1800b0e28`:
// bit 12: non-leading '_', bit 16: non-ASCII UTF-8 byte, bit 17: other non-RFC byte.
const FLAG_UNDERSCORE: u32 = 1 << 12;
const FLAG_UTF8: u32 = 1 << 16;
const FLAG_NON_STANDARD: u32 = 1 << 17;

#[inline]
fn validate_utf8_byte_step(ch_data: u8, trail: DWORD) -> Result<Option<DWORD>, DWORD> {
    if ch_data < 0x80 {
        if trail == 0 {
            return Ok(None);
        }
        return Err(ERROR_INVALID_DATA);
    }
    if (ch_data & 0x40) == 0 {
        // 0x80..=0xBF: continuation byte (10xxxxxx).
        if trail == 0 {
            return Err(ERROR_INVALID_DATA);
        }
        return Ok(Some(trail - 1));
    }
    // 0xC0..=0xFF: lead byte (11xxxxxx).
    if trail != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    if (ch_data & 0x20) == 0 {
        Ok(Some(1)) // 0xC0..=0xDF (2-byte lead)
    } else if (ch_data & 0x10) == 0 {
        Ok(Some(2)) // 0xE0..=0xEF (3-byte lead)
    } else if (ch_data & 0x08) == 0 {
        Ok(Some(3)) // 0xF0..=0xF7 (4-byte lead)
    } else {
        Err(ERROR_INVALID_DATA) // 0xF8..=0xFF
    }
}

pub unsafe extern "win64" fn DnsValidateUtf8Byte(
    ch_data: u8,
    pdw_trail_count: *mut DWORD,
) -> DWORD {
    if pdw_trail_count.is_null() || inaccessible(pdw_trail_count as usize, 4, false).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let trail = std::ptr::read_unaligned(pdw_trail_count);
    match validate_utf8_byte_step(ch_data, trail) {
        Ok(None) => ERROR_SUCCESS,
        Ok(Some(next_trail)) => {
            if inaccessible(pdw_trail_count as usize, 4, true).is_some() {
                return ERROR_INVALID_PARAMETER;
            }
            std::ptr::write_unaligned(pdw_trail_count, next_trail);
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn DnsUtf8ToUnicode(
    pch_utf8: *const u8,
    dw_utf8_length: DWORD,
    pw_unicode: *mut u16,
    dw_unicode_length: DWORD,
) -> DWORD {
    let cb_src = dw_utf8_length as i32;
    let cch_dst = dw_unicode_length as i32;
    if pch_utf8.is_null() || cb_src == 0 || cch_dst < 0 || (cch_dst > 0 && pw_unicode.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cb_src > 0 {
        if inaccessible(pch_utf8 as usize, cb_src as usize, false).is_some() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
    } else if read_terminated_bytes::<1>(pch_utf8 as usize, DEFAULT_MAX_STR_LEN).is_err() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cch_dst > 0 {
        let Some(dst_bytes) = (cch_dst as usize).checked_mul(2) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        if inaccessible(pw_unicode as usize, dst_bytes, true).is_some() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
    }
    MultiByteToWideChar(
        CP_UTF8,
        MB_ERR_INVALID_CHARS,
        pch_utf8,
        cb_src,
        pw_unicode,
        cch_dst,
    ) as DWORD
}

pub unsafe extern "win64" fn DnsUnicodeToUtf8(
    pw_unicode: *const u16,
    dw_unicode_length: DWORD,
    pch_utf8: *mut u8,
    dw_utf8_length: DWORD,
) -> DWORD {
    let cch_src = dw_unicode_length as i32;
    let cb_dst = dw_utf8_length as i32;
    if pw_unicode.is_null() || cch_src == 0 || cb_dst < 0 || (cb_dst > 0 && pch_utf8.is_null()) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cch_src > 0 {
        let Some(src_bytes) = (cch_src as usize).checked_mul(2) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        if inaccessible(pw_unicode as usize, src_bytes, false).is_some() {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
    } else if read_terminated_bytes::<2>(pw_unicode as usize, DEFAULT_MAX_STR_LEN).is_err() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if cb_dst > 0 && inaccessible(pch_utf8 as usize, cb_dst as usize, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    WideCharToMultiByte(
        CP_UTF8,
        0,
        pw_unicode,
        cch_src,
        pch_utf8,
        cb_dst,
        std::ptr::null(),
        std::ptr::null_mut(),
    ) as DWORD
}

pub unsafe extern "win64" fn DnsDowncaseDnsNameLabel(
    pch_result: *mut u8,
    pch_label: *const u8,
    cch_label: DWORD,
    dw_flags: DWORD,
) -> DWORD {
    let len = cch_label as usize;
    if len == 0 || len > DNS_MAX_LABEL_LENGTH {
        return DNS_DOWNCASE_ERROR;
    }
    if pch_result.is_null() || pch_label.is_null() {
        return DNS_DOWNCASE_ERROR;
    }
    if inaccessible(pch_label as usize, len, false).is_some() {
        return DNS_DOWNCASE_ERROR;
    }

    // Copy into a local scratch buffer first so in-place (pch_result == pch_label)
    // and failing calls never leave partial guest writes behind.
    let mut work = [0u8; DNS_MAX_LABEL_LENGTH + 1];
    std::ptr::copy_nonoverlapping(pch_label, work.as_mut_ptr(), len);

    let mut trail: DWORD = 0;
    let mut flags_seen: u32 = 0;

    for k in 0..len {
        let b = work[k];
        if trail != 0 {
            if (0x80..=0xbf).contains(&b) {
                trail -= 1;
                continue;
            }
            flags_seen |= FLAG_NON_STANDARD;
            // Retail falls through to normal classification without resetting `trail`.
        }

        if b == b'-' || b.is_ascii_digit() || b.is_ascii_uppercase() || b.is_ascii_lowercase() {
            if b.is_ascii_uppercase() {
                work[k] = b + 0x20;
            }
        } else if b >= 0x80 {
            match validate_utf8_byte_step(b, trail) {
                Ok(next) => {
                    if let Some(next_trail) = next {
                        trail = next_trail;
                    }
                    flags_seen |= FLAG_UTF8;
                }
                Err(_) => return DNS_DOWNCASE_ERROR,
            }
        } else if b == b'_' {
            // Leading underscore (e.g. `_tcp`) is RFC-permitted; non-leading sets bit 12.
            if k != 0 {
                flags_seen |= FLAG_UNDERSCORE;
            }
        } else if b == b'/' {
            // Interior slash (e.g. RFC 2317 `0/25`) is permitted; leading/trailing sets bit 17.
            if k == 0 || k + 1 == len {
                flags_seen |= FLAG_NON_STANDARD;
            }
        } else if b == b'*' {
            // Trailing/single asterisk is permitted; earlier positions set bit 17.
            if k + 1 != len {
                flags_seen |= FLAG_NON_STANDARD;
            }
        } else {
            flags_seen |= FLAG_NON_STANDARD;
        }
    }

    if flags_seen != 0 {
        if (flags_seen & FLAG_NON_STANDARD) != 0 && dw_flags != DNS_ALLOW_ALL_NAMES {
            return DNS_DOWNCASE_ERROR;
        }
        if (flags_seen & FLAG_UTF8) != 0 {
            if dw_flags != DNS_ALLOW_MULTIBYTE_NAMES && dw_flags != DNS_ALLOW_ALL_NAMES {
                return DNS_DOWNCASE_ERROR;
            }

            let mut wbuf = [0u16; DNS_MAX_LABEL_LENGTH + 1];
            let wlen = MultiByteToWideChar(
                CP_UTF8,
                MB_ERR_INVALID_CHARS,
                work.as_ptr(),
                len as i32,
                wbuf.as_mut_ptr(),
                wbuf.len() as i32,
            );
            if wlen <= 0 || (wlen as usize) > wbuf.len() {
                return DNS_DOWNCASE_ERROR;
            }

            // Replicate helper `0x18006a740`: copy up to first NUL into a zeroed
            // stack copy, then run LCMapStringW(LOCALE_INVARIANT, LCMAP_LOWERCASE).
            let wlen_usize = wlen as usize;
            let mut tmp = [0u16; DNS_MAX_LABEL_LENGTH + 2];
            for i in 0..wlen_usize {
                if wbuf[i] == 0 {
                    break;
                }
                tmp[i] = wbuf[i];
            }
            if LCMapStringW(
                LOCALE_INVARIANT,
                LCMAP_LOWERCASE,
                tmp.as_ptr(),
                wlen,
                wbuf.as_mut_ptr(),
                wlen,
            ) != wlen
            {
                return DNS_DOWNCASE_ERROR;
            }

            let mut utf8_out = [0u8; DNS_MAX_LABEL_LENGTH + 1];
            let utf8_len = DnsUnicodeToUtf8(
                wbuf.as_ptr(),
                wlen as DWORD,
                utf8_out.as_mut_ptr(),
                utf8_out.len() as DWORD,
            );
            let out_len = utf8_len as usize;
            if out_len == 0 || out_len > DNS_MAX_LABEL_LENGTH {
                return DNS_DOWNCASE_ERROR;
            }
            if inaccessible(pch_result as usize, out_len + 1, true).is_some() {
                return DNS_DOWNCASE_ERROR;
            }
            std::ptr::copy_nonoverlapping(utf8_out.as_ptr(), pch_result, out_len);
            std::ptr::write_unaligned(pch_result.add(out_len), 0);
            return utf8_len;
        }
        if (flags_seen & FLAG_UNDERSCORE) != 0 && dw_flags == 0 {
            return DNS_DOWNCASE_ERROR;
        }
    }

    if inaccessible(pch_result as usize, len + 1, true).is_some() {
        return DNS_DOWNCASE_ERROR;
    }
    std::ptr::copy_nonoverlapping(work.as_ptr(), pch_result, len);
    std::ptr::write_unaligned(pch_result.add(len), 0);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_UNICODE_TRANSLATION};

    #[test]
    fn validate_utf8_byte_state_machine_and_guards() {
        unsafe {
            const SENTINEL: DWORD = 0x1357_2468;
            set_last_error(SENTINEL);

            // Odd-aligned trail counter slot.
            let mut raw = [0xAAu8; 6];
            let trail_ptr = raw.as_mut_ptr().add(1).cast::<DWORD>();
            trail_ptr.write_unaligned(0);

            // Pure ASCII bytes leave trail=0 and LastError untouched.
            for b in [0x00u8, b'A', b'-', 0x7f] {
                assert_eq!(DnsValidateUtf8Byte(b, trail_ptr), ERROR_SUCCESS);
                assert_eq!(trail_ptr.read_unaligned(), 0);
            }
            assert_eq!(last_error(), SENTINEL);

            // Stray continuation byte when trail == 0 fails without mutating trail.
            assert_eq!(DnsValidateUtf8Byte(0x80, trail_ptr), ERROR_INVALID_DATA);
            assert_eq!(DnsValidateUtf8Byte(0xbf, trail_ptr), ERROR_INVALID_DATA);
            assert_eq!(trail_ptr.read_unaligned(), 0);

            // 2-byte, 3-byte, and 4-byte UTF-8 sequences.
            assert_eq!(DnsValidateUtf8Byte(0xc3, trail_ptr), ERROR_SUCCESS);
            assert_eq!(trail_ptr.read_unaligned(), 1);
            assert_eq!(DnsValidateUtf8Byte(0x61, trail_ptr), ERROR_INVALID_DATA);
            assert_eq!(trail_ptr.read_unaligned(), 1);
            assert_eq!(DnsValidateUtf8Byte(0xc3, trail_ptr), ERROR_INVALID_DATA);
            assert_eq!(trail_ptr.read_unaligned(), 1);
            assert_eq!(DnsValidateUtf8Byte(0xa9, trail_ptr), ERROR_SUCCESS);
            assert_eq!(trail_ptr.read_unaligned(), 0);

            for &(lead, trails) in &[(0xe2u8, 2u32), (0xf0u8, 3u32)] {
                assert_eq!(DnsValidateUtf8Byte(lead, trail_ptr), ERROR_SUCCESS);
                assert_eq!(trail_ptr.read_unaligned(), trails);
                for rem in (0..trails).rev() {
                    assert_eq!(DnsValidateUtf8Byte(0x9f, trail_ptr), ERROR_SUCCESS);
                    assert_eq!(trail_ptr.read_unaligned(), rem);
                }
            }

            // 0xF8..=0xFF are always rejected.
            for b in 0xf8u8..=0xff {
                assert_eq!(DnsValidateUtf8Byte(b, trail_ptr), ERROR_INVALID_DATA);
                assert_eq!(trail_ptr.read_unaligned(), 0);
            }

            // Guard bytes around the odd-aligned counter remain untouched.
            assert_eq!(raw[0], 0xAA);
            assert_eq!(raw[5], 0xAA);
            assert_eq!(last_error(), SENTINEL);

            // Null and inaccessible pointers fail cleanly.
            assert_eq!(
                DnsValidateUtf8Byte(b'a', std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                DnsValidateUtf8Byte(b'a', 0x1000usize as *mut DWORD),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn utf8_and_unicode_roundtrip_size_query_and_errors() {
        unsafe {
            // Explicit-length BMP + non-BMP (surrogate pair U+1F600) roundtrip on odd-aligned WCHAR buffer.
            let src = "München-\u{1F600}";
            let expected_w: Vec<u16> = src.encode_utf16().collect();

            let needed_w =
                DnsUtf8ToUnicode(src.as_ptr(), src.len() as DWORD, std::ptr::null_mut(), 0);
            assert_eq!(needed_w, expected_w.len() as DWORD);

            let mut w_raw = [0xCCu8; 64];
            let unaligned_w = w_raw.as_mut_ptr().add(1).cast::<u16>();

            // Insufficient destination fails with ERROR_INSUFFICIENT_BUFFER.
            set_last_error(0);
            assert_eq!(
                DnsUtf8ToUnicode(src.as_ptr(), src.len() as DWORD, unaligned_w, 2),
                0
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);

            let got_w = DnsUtf8ToUnicode(
                src.as_ptr(),
                src.len() as DWORD,
                unaligned_w,
                expected_w.len() as DWORD,
            );
            assert_eq!(got_w, expected_w.len() as DWORD);
            for (i, &unit) in expected_w.iter().enumerate() {
                assert_eq!(unaligned_w.add(i).read_unaligned(), unit);
            }
            assert_eq!(w_raw[0], 0xCC);

            // Roundtrip back to UTF-8 from the odd-aligned WCHAR buffer.
            let needed_u8 = DnsUnicodeToUtf8(
                unaligned_w,
                expected_w.len() as DWORD,
                std::ptr::null_mut(),
                0,
            );
            assert_eq!(needed_u8, src.len() as DWORD);

            let mut out_u8 = [0xDDu8; 32];
            set_last_error(0);
            assert_eq!(
                DnsUnicodeToUtf8(
                    unaligned_w,
                    expected_w.len() as DWORD,
                    out_u8.as_mut_ptr(),
                    3
                ),
                0
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);

            let got_u8 = DnsUnicodeToUtf8(
                unaligned_w,
                expected_w.len() as DWORD,
                out_u8.as_mut_ptr(),
                out_u8.len() as DWORD,
            );
            assert_eq!(got_u8, src.len() as DWORD);
            assert_eq!(&out_u8[..got_u8 as usize], src.as_bytes());

            // NUL-terminated (-1) conversion includes the terminator in count and output.
            let src_z = b"Caf\xc3\xa9\0";
            let mut w_z = [0xFFFFu16; 8];
            let n_wz = DnsUtf8ToUnicode(src_z.as_ptr(), u32::MAX, w_z.as_mut_ptr(), 8);
            assert_eq!(n_wz, 5); // C, a, f, é, NUL
            assert_eq!(
                &w_z[..5],
                &[b'C' as u16, b'a' as u16, b'f' as u16, 0x00e9, 0]
            );

            let mut u8_z = [0xEEu8; 16];
            let n_u8z = DnsUnicodeToUtf8(w_z.as_ptr(), u32::MAX, u8_z.as_mut_ptr(), 16);
            assert_eq!(n_u8z, src_z.len() as DWORD);
            assert_eq!(&u8_z[..n_u8z as usize], src_z);

            // Strict UTF-8 validation (MB_ERR_INVALID_CHARS) rejects invalid sequences.
            for bad in [
                &[0xffu8][..],
                &[0x80u8][..],
                &[0xc0u8, 0xaf][..],
                &[0xedu8, 0xa0, 0x80][..],
                &[0xe2u8, 0x82][..],
            ] {
                set_last_error(0);
                assert_eq!(
                    DnsUtf8ToUnicode(bad.as_ptr(), bad.len() as DWORD, w_z.as_mut_ptr(), 8),
                    0
                );
                assert_eq!(last_error(), ERROR_NO_UNICODE_TRANSLATION);
            }

            // DnsUnicodeToUtf8 uses dwFlags = 0, replacing unpaired surrogates with U+FFFD.
            let unpaired = [0xd800u16];
            let mut repl = [0u8; 8];
            let n_repl = DnsUnicodeToUtf8(unpaired.as_ptr(), 1, repl.as_mut_ptr(), 8);
            assert_eq!(n_repl, 3);
            assert_eq!(&repl[..3], "\u{FFFD}".as_bytes());

            // Null, zero-length, negative-capacity, and inaccessible pointer guards.
            set_last_error(0);
            assert_eq!(
                DnsUtf8ToUnicode(std::ptr::null(), 1, w_z.as_mut_ptr(), 8),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsUtf8ToUnicode(src.as_ptr(), 0, w_z.as_mut_ptr(), 8), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(
                DnsUtf8ToUnicode(0x1000usize as *const u8, 4, w_z.as_mut_ptr(), 8),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(
                DnsUtf8ToUnicode(src.as_ptr(), 4, 0x1000usize as *mut u16, 4),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(
                DnsUnicodeToUtf8(std::ptr::null(), 1, repl.as_mut_ptr(), 8),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(DnsUnicodeToUtf8(w_z.as_ptr(), 0, repl.as_mut_ptr(), 8), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(
                DnsUnicodeToUtf8(0x1000usize as *const u16, 2, repl.as_mut_ptr(), 8),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            set_last_error(0);
            assert_eq!(
                DnsUnicodeToUtf8(w_z.as_ptr(), 2, 0x1000usize as *mut u8, 8),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn downcase_dns_name_label_modes_utf8_expansion_and_exports() {
        unsafe {
            const SENTINEL: DWORD = 0x2468_1357;
            let mut out = [0xAAu8; 72];

            // Standard ASCII returns 0 and writes lowercase + NUL, preserving LastError.
            set_last_error(SENTINEL);
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), b"HOST-01".as_ptr(), 7, 0),
                0
            );
            assert_eq!(&out[..8], b"host-01\0");
            assert_eq!(last_error(), SENTINEL);

            // In-place downcasing (pchResult == pchLabel).
            let mut inplace = *b"MiXeD-9\xff";
            assert_eq!(
                DnsDowncaseDnsNameLabel(inplace.as_mut_ptr(), inplace.as_ptr(), 7, 0),
                0
            );
            assert_eq!(&inplace[..8], b"mixed-9\0");

            // Length bounds: 0 and 64 fail; 63 succeeds.
            let max_label = [b'Z'; 64];
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), max_label.as_ptr(), 0, 3),
                DNS_DOWNCASE_ERROR
            );
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), max_label.as_ptr(), 64, 3),
                DNS_DOWNCASE_ERROR
            );
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), max_label.as_ptr(), 63, 0),
                0
            );
            assert!(out[..63].iter().all(|&b| b == b'z'));
            assert_eq!(out[63], 0);

            // Leading '_', interior '/', single/trailing '*' permitted under dwFlags=0.
            for (input, expected) in [
                (&b"_TCP"[..], &b"_tcp\0"[..]),
                (&b"0/25"[..], &b"0/25\0"[..]),
                (&b"*"[..], &b"*\0"[..]),
                (&b"FOO*"[..], &b"foo*\0"[..]),
            ] {
                assert_eq!(
                    DnsDowncaseDnsNameLabel(
                        out.as_mut_ptr(),
                        input.as_ptr(),
                        input.len() as DWORD,
                        0
                    ),
                    0
                );
                assert_eq!(&out[..expected.len()], expected);
            }

            // Non-leading '_' rejected under dwFlags=0, accepted under dwFlags=1..=3.
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), b"A_B".as_ptr(), 3, 0),
                DNS_DOWNCASE_ERROR
            );
            for flags in [1u32, 2, 3] {
                assert_eq!(
                    DnsDowncaseDnsNameLabel(out.as_mut_ptr(), b"A_B".as_ptr(), 3, flags),
                    0
                );
                assert_eq!(&out[..4], b"a_b\0");
            }

            // Non-standard ASCII ('/A', 'A/', '*A', 'A.B', 'A!B') requires dwFlags=3.
            for bad in [&b"/A"[..], &b"A/"[..], &b"*A"[..], &b"A.B"[..], &b"A!B"[..]] {
                for flags in [0u32, 1, 2] {
                    assert_eq!(
                        DnsDowncaseDnsNameLabel(
                            out.as_mut_ptr(),
                            bad.as_ptr(),
                            bad.len() as DWORD,
                            flags
                        ),
                        DNS_DOWNCASE_ERROR
                    );
                }
                assert_eq!(
                    DnsDowncaseDnsNameLabel(out.as_mut_ptr(), bad.as_ptr(), bad.len() as DWORD, 3),
                    0
                );
                assert_eq!(out[bad.len()], 0);
            }

            // UTF-8 labels rejected under dwFlags=0,1,4; downcased under dwFlags=2,3
            // returning resulting UTF-8 byte length (1..=63).
            let utf8_in = "M\u{00DC}NCHEN-I";
            let utf8_exp = "m\u{00FC}nchen-i";
            for flags in [0u32, 1, 4] {
                assert_eq!(
                    DnsDowncaseDnsNameLabel(
                        out.as_mut_ptr(),
                        utf8_in.as_ptr(),
                        utf8_in.len() as DWORD,
                        flags
                    ),
                    DNS_DOWNCASE_ERROR
                );
            }
            for flags in [2u32, 3] {
                let n = DnsDowncaseDnsNameLabel(
                    out.as_mut_ptr(),
                    utf8_in.as_ptr(),
                    utf8_in.len() as DWORD,
                    flags,
                );
                assert_eq!(n, utf8_exp.len() as DWORD);
                assert_eq!(&out[..utf8_exp.len()], utf8_exp.as_bytes());
                assert_eq!(out[utf8_exp.len()], 0);
            }

            // UTF-8 + non-standard ASCII requires dwFlags=3.
            let mixed_special = "CAF\u{00C9}!1";
            let mixed_exp = "caf\u{00E9}!1";
            assert_eq!(
                DnsDowncaseDnsNameLabel(
                    out.as_mut_ptr(),
                    mixed_special.as_ptr(),
                    mixed_special.len() as DWORD,
                    2
                ),
                DNS_DOWNCASE_ERROR
            );
            let n_ms = DnsDowncaseDnsNameLabel(
                out.as_mut_ptr(),
                mixed_special.as_ptr(),
                mixed_special.len() as DWORD,
                3,
            );
            assert_eq!(n_ms, mixed_exp.len() as DWORD);
            assert_eq!(&out[..mixed_exp.len()], mixed_exp.as_bytes());
            assert_eq!(out[mixed_exp.len()], 0);

            // UTF-8 length expansion: U+023A (2 bytes) -> U+2C65 (3 bytes).
            let exp_one = "\u{023A}";
            let exp_one_low = "\u{2C65}";
            assert_eq!(
                DnsDowncaseDnsNameLabel(
                    out.as_mut_ptr(),
                    exp_one.as_ptr(),
                    exp_one.len() as DWORD,
                    2
                ),
                3
            );
            assert_eq!(&out[..3], exp_one_low.as_bytes());
            assert_eq!(out[3], 0);

            // 21 x U+023A (42 bytes) -> 63 bytes succeeds; 21 x U+023A + 'a' (43 bytes) -> 64 bytes fails.
            let fit_63 = "\u{023A}".repeat(21);
            assert_eq!(
                DnsDowncaseDnsNameLabel(
                    out.as_mut_ptr(),
                    fit_63.as_ptr(),
                    fit_63.len() as DWORD,
                    2
                ),
                63
            );
            assert_eq!(out[63], 0);

            let overflow_64 = format!("{}a", "\u{023A}".repeat(21));
            assert_eq!(
                DnsDowncaseDnsNameLabel(
                    out.as_mut_ptr(),
                    overflow_64.as_ptr(),
                    overflow_64.len() as DWORD,
                    2
                ),
                DNS_DOWNCASE_ERROR
            );

            // Invalid UTF-8 always fails even with dwFlags=3.
            for bad_utf8 in [
                &[0xffu8][..],
                &[0x80u8][..],
                &[0xc3u8][..],
                &[0xc3u8, b'a'][..],
                &[0xc0u8, 0xaf][..],
            ] {
                assert_eq!(
                    DnsDowncaseDnsNameLabel(
                        out.as_mut_ptr(),
                        bad_utf8.as_ptr(),
                        bad_utf8.len() as DWORD,
                        3
                    ),
                    DNS_DOWNCASE_ERROR
                );
            }

            // Null and inaccessible pointer guards leave output untouched.
            out.fill(0x55);
            assert_eq!(
                DnsDowncaseDnsNameLabel(std::ptr::null_mut(), b"ok".as_ptr(), 2, 0),
                DNS_DOWNCASE_ERROR
            );
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), std::ptr::null(), 2, 0),
                DNS_DOWNCASE_ERROR
            );
            assert_eq!(
                DnsDowncaseDnsNameLabel(out.as_mut_ptr(), 0x1000usize as *const u8, 2, 0),
                DNS_DOWNCASE_ERROR
            );
            assert_eq!(
                DnsDowncaseDnsNameLabel(0x1000usize as *mut u8, b"ok".as_ptr(), 2, 0),
                DNS_DOWNCASE_ERROR
            );
            assert!(out.iter().all(|&b| b == 0x55));

            // Verify all 4 exports are registered as real native providers once wired.
            for name in [
                "DnsValidateUtf8Byte",
                "DnsUtf8ToUnicode",
                "DnsUnicodeToUtf8",
                "DnsDowncaseDnsNameLabel",
            ] {
                let addr = crate::lookup("dnsapi.dll", name)
                    .unwrap_or_else(|| panic!("missing dnsapi.dll!{name}"));
                assert!(
                    !crate::is_wine_stub(addr),
                    "dnsapi.dll!{name} still routed to wine stub"
                );
            }
        }
    }
}
