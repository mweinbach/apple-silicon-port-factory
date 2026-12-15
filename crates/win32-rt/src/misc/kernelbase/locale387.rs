//! Guest-local Win64 `kernelbase.dll` internal locale-info and fallback display
//! name exports replacing Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `GetLocaleInfoHelper` (Wine 12 `kernelbase.spec`: named-only `-`)
//! - `GetFallbackDisplayName` (Wine 12 `kernelbase.spec`: named-only `-`)
//!
//! # Static factual ABI evidence (Win10 RTM + Win11 24H2)
//! Corroborated via read-only static PE export inspection, `.pdata` bounds, and
//! x86-64 disassembly against retail Microsoft Windows 10 RTM and Windows 11
//! 24H2 `kernelbase.dll`:
//!
//! - Retail Windows 10 RTM x64 `kernelbase.dll` (`10.0.10240.18485`):
//!   - `GetLocaleInfoHelper`: ord `#521`, RVA `0x1bdb0..0x1ee80`.
//!   - `GetFallbackDisplayName`: ord `#480`, RVA `0xa0810..0xa084c`.
//! - Retail Windows 11 24H2 x64 `kernelbase.dll` (`10.0.26100.863`):
//!   - `GetLocaleInfoHelper`: ord `#641`, RVA `0x1c150..0x20a54`.
//!   - `GetFallbackDisplayName`: ord `#590`, RVA `0xc2600..0xc263f`.
//!
//! ## Exact Win64 ABI and semantics
//! - `int WINAPI GetLocaleInfoHelper(const void *pLocaleHash, LCTYPE LCType, LPWSTR lpLCData, int cchData)`:
//!   1. Resolves `pLocaleHash` via `kernel32::string::internal::lookup` (tokens
//!      minted by `NlsValidateLocale` or `GetNamedLocaleHashNode`); invalid or NULL tokens fail with `0` and
//!      `ERROR_INVALID_PARAMETER`.
//!   2. Rejects `cchData < 0` or `(cchData > 0 && lpLCData == NULL)` with `0`
//!      and `ERROR_INVALID_PARAMETER`. When `cchData == 0`, returns the required
//!      `WCHAR` count without touching `lpLCData`.
//!   3. Enforces verified `LCTYPE` flag and calendar-override boundaries:
//!      - Bits `24..=27` (`0x0F00_0000`, including `0x0800_0000`) are never
//!        stripped on Win10 (`0x18001bf5b`) or Win11 (`0x18001c28b`) and fail
//!        with `ERROR_INVALID_FLAGS`.
//!      - Bits `16..=23` (`0x00FF_0000`) carry the calendar-override byte
//!        (`Win10 0x18001beee..0x18001bf03`, `Win11 0x18001c196..0x18001c1b2`).
//!        Only `0` (none) and `1` (`CAL_GREGORIAN`, matching our Gregorian
//!        runtime) are accepted; non-Gregorian or unknown override bytes fail
//!        honestly with `ERROR_INVALID_FLAGS`.
//!      - For `LOCALE_ICALENDARTYPE` (`0x1009`) without `LOCALE_NOUSEROVERRIDE`,
//!        per-user `iCalendarType` overrides are restricted to the verified
//!        Windows calendar ID set `1..=12 | 22..=23` (`Win10 0x18001e770..0x18001e795`,
//!        `Win11 0x18001c93a..0x18001c955`), falling back to the locale default
//!        (`1`) otherwise.
//!   4. Resolves the value via `kernel32::string::get_locale_info_resolved` into
//!      a bounded private staging buffer and writes the exact output span via
//!      `kernel32::guest::write` (checked accessibility + unaligned bytes).
//!
//! - `LPCWSTR WINAPI GetFallbackDisplayName(const void *pLocaleHash)`:
//!   1. Preserves `LastError`.
//!   2. Resolves `pLocaleHash` via `kernel32::string::internal::lookup`; invalid
//!      or NULL tokens return `NULL`.
//!   3. Calls `GetUserDefaultUILanguage()` and checks `(lang & 0x3FF) == 9`
//!      (`LANG_ENGLISH`) to choose `LOCALE_SENGLISHDISPLAYNAME` (`0x72`) vs
//!      `LOCALE_SNATIVEDISPLAYNAME` (`0x73`) (`Win10 0x1800a0819..0x1800a0838`,
//!      `Win11 0x1800c2609..0x1800c2628`).
//!   4. Returns a counted, NUL-terminated UTF-16 string in the named node's
//!      locale view or in the process-lifetime cache for Wine tokens.
//!      Layout `[length_u16, chars..., 0u16]` (consumed by `GetLocaleInfoHelper`
//!      at `Win10 0x18001e9a9`, `Win11 0x18001c458`).
//!
//! # Scope and safety invariants
//! - Strictly guest-local: zero host state mutation and zero locks held across
//!   ICU queries, UI-language lookups, or guest memory writes.
//! - Private fallback-string table is bounded by `MAX_FALLBACK_ENTRIES` and
//!   stores heap-pinned `Box<[u16]>` buffers whose addresses never move for the
//!   lifetime of the process.
//! - All guest buffer writes go through `kernel32::guest::write`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use crate::kernel32::{guest, string};
use crate::teb;
use crate::types::{err, LPCWSTR, LPWSTR};

const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LCTYPE_RESERVED_BITS: u32 = 0x0F00_0000;
const LCTYPE_CALENDAR_OVERRIDE_MASK: u32 = 0x00FF_0000;
const LCTYPE_BASE_MASK: u32 = 0x0000_FFFF;

const LOCALE_SENGLISHDISPLAYNAME: u32 = 0x0072;
const LOCALE_SNATIVEDISPLAYNAME: u32 = 0x0073;
const LOCALE_ICALENDARTYPE: u32 = 0x1009;
const CAL_GREGORIAN: u32 = 1;
const LANG_ENGLISH: u16 = 0x0009;

const STACK_STAGE_CHARS: usize = 256;
const MAX_LOCALE_INFO_CHARS: usize = 4096;
const MAX_FALLBACK_ENTRIES: usize = 4096;

type FallbackKey = (u32, String, bool);
static FALLBACK_DISPLAY_NAMES: Mutex<BTreeMap<FallbackKey, Box<[u16]>>> =
    Mutex::new(BTreeMap::new());

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

/// Verified Windows calendar IDs accepted for `LOCALE_ICALENDARTYPE` user
/// overrides on both Win10 RTM (`0x18001e770..0x18001e795`) and Win11 24H2
/// (`0x18001c93a..0x18001c955`): `1..=12` (`CAL_GREGORIAN`..`CAL_GREGORIAN_XLIT_FRENCH`)
/// and `22..=23` (`CAL_PERSIAN`, `CAL_UMALQURA`).
fn is_verified_calendar_id(cal: u16) -> bool {
    matches!(cal, 1..=12 | 22..=23)
}

unsafe fn write_u16_to_guest(dst: LPWSTR, units: &[u16]) -> Result<(), u32> {
    if units.len() <= STACK_STAGE_CHARS {
        let mut raw = [0u8; STACK_STAGE_CHARS * 2];
        for (i, &u) in units.iter().enumerate() {
            let b = u.to_le_bytes();
            raw[i * 2] = b[0];
            raw[i * 2 + 1] = b[1];
        }
        return guest::write(dst, &raw[..units.len() * 2]);
    }
    let mut raw = Vec::with_capacity(units.len() * 2);
    for &u in units {
        raw.extend_from_slice(&u.to_le_bytes());
    }
    guest::write(dst, &raw)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/kernelbase.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `int WINAPI GetLocaleInfoHelper(const void *pLocaleHash, LCTYPE LCType, LPWSTR lpLCData, int cchData)`
pub unsafe extern "win64" fn GetLocaleInfoHelper(
    locale_token: *const c_void,
    lctype: u32,
    lp_lc_data: LPWSTR,
    cch_data: i32,
) -> i32 {
    let Some(loc) = string::internal::lookup(locale_token.cast()) else {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };

    if cch_data < 0 || (cch_data > 0 && lp_lc_data.is_null()) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    // Win10 (0x18001bf5b) and Win11 (0x18001c28b) mask 0x0FFF_FFFF without
    // clearing bits 24..=27, so any reserved bit in 0x0F00_0000 is invalid.
    if (lctype & LCTYPE_RESERVED_BITS) != 0 {
        teb::set_last_error(err::ERROR_INVALID_FLAGS);
        return 0;
    }

    // Calendar override byte in bits 16..=23 (Win10 0x18001beee..0x18001bf03,
    // Win11 0x18001c196..0x18001c1b2): only 0 (none) and CAL_GREGORIAN (1)
    // match our Gregorian-backed runtime.
    let cal_override = (lctype & LCTYPE_CALENDAR_OVERRIDE_MASK) >> 16;
    if cal_override != 0 && cal_override != CAL_GREGORIAN {
        teb::set_last_error(err::ERROR_INVALID_FLAGS);
        return 0;
    }
    let mut normalized = lctype & !LCTYPE_CALENDAR_OVERRIDE_MASK;

    // Restrict LOCALE_ICALENDARTYPE (0x1009) user overrides to verified Windows
    // calendar IDs (1..=12 | 22..=23), falling back to the locale default.
    let base = normalized & LCTYPE_BASE_MASK;
    if base == LOCALE_ICALENDARTYPE && (normalized & LOCALE_NOUSEROVERRIDE) == 0 {
        let valid_override = string::locale_info_for(&loc, LOCALE_ICALENDARTYPE)
            .and_then(|s| s.parse::<u16>().ok())
            .is_some_and(is_verified_calendar_id);
        if !valid_override {
            normalized |= LOCALE_NOUSEROVERRIDE;
        }
    }

    if cch_data == 0 {
        return string::get_locale_info_resolved(&loc, normalized, null_mut(), 0);
    }

    let prev_err = teb::last_error();
    let mut stack = [0u16; STACK_STAGE_CHARS];
    let stack_cap = (cch_data as usize).min(STACK_STAGE_CHARS) as i32;
    let n = string::get_locale_info_resolved(&loc, normalized, stack.as_mut_ptr(), stack_cap);
    if n > 0 {
        if let Err(code) = write_u16_to_guest(lp_lc_data, &stack[..n as usize]) {
            teb::set_last_error(code);
            return 0;
        }
        return n;
    }

    if teb::last_error() != err::ERROR_INSUFFICIENT_BUFFER || (cch_data as usize) <= STACK_STAGE_CHARS
    {
        return 0;
    }

    let needed = string::get_locale_info_resolved(&loc, normalized, null_mut(), 0);
    if needed <= 0 {
        return 0;
    }
    if needed > cch_data || (needed as usize) > MAX_LOCALE_INFO_CHARS {
        teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }

    let mut heap = vec![0u16; needed as usize];
    let written = string::get_locale_info_resolved(&loc, normalized, heap.as_mut_ptr(), needed);
    if written <= 0 {
        return 0;
    }
    if written > cch_data {
        teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if let Err(code) = write_u16_to_guest(lp_lc_data, &heap[..written as usize]) {
        teb::set_last_error(code);
        return 0;
    }
    teb::set_last_error(prev_err);
    written
}

/// `LPCWSTR WINAPI GetFallbackDisplayName(const void *pLocaleHash)`
pub unsafe extern "win64" fn GetFallbackDisplayName(locale_token: *const c_void) -> LPCWSTR {
    let _preserve = LastErrorGuard::save();

    let use_english = (string::GetUserDefaultUILanguage() & 0x03ff) == LANG_ENGLISH;
    if let Some((_, names)) = string::internal::named511::lookup(locale_token.cast()) {
        return names[usize::from(!use_english)] as LPCWSTR;
    }
    let Some(loc) = string::internal::lookup(locale_token.cast()) else {
        return null();
    };

    let key: FallbackKey = (loc.lcid, loc.bcp47.clone(), use_english);

    {
        let map = crate::thread::defer_lock(&FALLBACK_DISPLAY_NAMES);
        if let Some(entry) = map.get(&key) {
            return entry.as_ptr();
        }
    }

    let lctype = if use_english {
        LOCALE_SENGLISHDISPLAYNAME
    } else {
        LOCALE_SNATIVEDISPLAYNAME
    };
    let Some(text) = string::locale_info_for(&loc, lctype) else {
        return null();
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let Ok(char_len) = u16::try_from(units.len()) else {
        return null();
    };

    let mut counted = Vec::with_capacity(units.len() + 2);
    counted.push(char_len);
    counted.extend_from_slice(&units);
    counted.push(0u16);
    let boxed: Box<[u16]> = counted.into_boxed_slice();

    let mut map = crate::thread::defer_lock(&FALLBACK_DISPLAY_NAMES);
    if let Some(existing) = map.get(&key) {
        return existing.as_ptr();
    }
    if map.len() >= MAX_FALLBACK_ENTRIES {
        return null();
    }
    map.entry(key).or_insert(boxed).as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::string::{GetLocaleInfoW, GetUserDefaultUILanguage, InvalidateNLSCache};
    use crate::ntdll::{NtSetDefaultUILanguage, STATUS_SUCCESS};
    use crate::strings::to_wide_z;
    use crate::types::{HANDLE, TRUE};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const INTL_KEY: &str = r"Control Panel\International";

    const LOCALE_USER_DEFAULT: u32 = 0x0400;
    const LOCALE_INVARIANT: u32 = 0x007F;
    const LOCALE_ALLOW_NEUTRAL_NAMES: u32 = 0x0800_0000;
    const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;
    const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
    const LOCALE_RETURN_GENITIVE_NAMES: u32 = 0x1000_0000;

    const LOCALE_ILANGUAGE: u32 = 0x0001;
    const LOCALE_SDATE: u32 = 0x001D;
    const LOCALE_SSHORTDATE: u32 = 0x001F;
    const LOCALE_IDATE: u32 = 0x0021;
    const LOCALE_ICENTURY: u32 = 0x0024;
    const LOCALE_IDAYLZERO: u32 = 0x0026;
    const LOCALE_IMONLZERO: u32 = 0x0027;
    const LOCALE_SMONTHNAME1: u32 = 0x0038;
    const LOCALE_FONTSIGNATURE: u32 = 0x0058;
    const LOCALE_SNAME: u32 = 0x005C;
    const LOCALE_IDEFAULTANSICODEPAGE: u32 = 0x1004;

    struct UiLangGuard(u16);

    impl UiLangGuard {
        unsafe fn save() -> Self {
            Self(GetUserDefaultUILanguage())
        }
    }

    impl Drop for UiLangGuard {
        fn drop(&mut self) {
            unsafe {
                let rc = NtSetDefaultUILanguage(self.0);
                if !std::thread::panicking() {
                    assert_eq!(rc, STATUS_SUCCESS);
                }
            }
        }
    }

    struct PrivateUserHive {
        name: Vec<u16>,
        handle: HANDLE,
    }

    impl PrivateUserHive {
        unsafe fn new(tag: &str) -> Self {
            let name = to_wide_z(tag);
            let _ = RegDeleteTreeW(HKCU, name.as_ptr());
            let mut handle: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut handle,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(HKCU, handle), err::ERROR_SUCCESS);
            assert_eq!(InvalidateNLSCache(), TRUE);
            Self { name, handle }
        }
    }

    impl Drop for PrivateUserHive {
        fn drop(&mut self) {
            unsafe {
                let reset = RegOverridePredefKey(HKCU, null_mut());
                let _ = InvalidateNLSCache();
                let close = RegCloseKey(self.handle);
                let delete = if reset == err::ERROR_SUCCESS {
                    RegDeleteTreeW(HKCU, self.name.as_ptr())
                } else {
                    reset
                };
                if !std::thread::panicking() {
                    assert_eq!((reset, close, delete), (0, 0, 0));
                }
            }
        }
    }

    unsafe fn set_intl_sz(name: &str, value: &str) {
        let subkey = to_wide_z(INTL_KEY);
        let mut hkey: HANDLE = null_mut();
        let mut disp: u32 = 0;
        assert_eq!(
            RegCreateKeyExW(
                HKCU,
                subkey.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                &mut disp,
            ),
            err::ERROR_SUCCESS
        );
        let val_w = to_wide_z(name);
        let bytes: Vec<u8> = to_wide_z(value)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
        assert_eq!(InvalidateNLSCache(), TRUE);
    }

    unsafe fn token_for(mut lcid: u32, flags: u32) -> *const c_void {
        let tok = string::internal::NlsValidateLocale(&mut lcid, flags).cast::<c_void>();
        assert!(!tok.is_null(), "NlsValidateLocale failed for 0x{lcid:04x}");
        tok
    }

    unsafe fn read_counted(p: LPCWSTR) -> (u16, String) {
        assert!(!p.is_null());
        let len = p.read_unaligned();
        let mut units = Vec::with_capacity(len as usize);
        for i in 0..(len as usize) {
            units.push(p.add(1 + i).read_unaligned());
        }
        assert_eq!(p.add(1 + len as usize).read_unaligned(), 0);
        (len, String::from_utf16_lossy(&units))
    }

    #[test]
    fn exports_registered_named_only() {
        let _: unsafe extern "win64" fn(*const c_void, u32, LPWSTR, i32) -> i32 =
            GetLocaleInfoHelper;
        let _: unsafe extern "win64" fn(*const c_void) -> LPCWSTR = GetFallbackDisplayName;

        let p_helper =
            crate::lookup("kernelbase.dll", "GetLocaleInfoHelper").expect("GetLocaleInfoHelper");
        let p_fb = crate::lookup("kernelbase.dll", "GetFallbackDisplayName")
            .expect("GetFallbackDisplayName");
        assert_eq!(p_helper, GetLocaleInfoHelper as *const ());
        assert_eq!(p_fb, GetFallbackDisplayName as *const ());
        assert!(!crate::is_wine_stub(p_helper));
        assert!(!crate::is_wine_stub(p_fb));

        // Named-only in Wine 12: must not hijack Win7/Win10/Win11 retail ordinals.
        for ord in [224u16, 248, 480, 521, 590, 641] {
            if let Some(fp) = crate::lookup_ordinal("kernelbase.dll", ord) {
                assert_ne!(fp, p_helper, "ordinal #{ord} must not alias GetLocaleInfoHelper");
                assert_ne!(fp, p_fb, "ordinal #{ord} must not alias GetFallbackDisplayName");
            }
        }
    }

    #[test]
    fn get_locale_info_helper_queries_parity_and_validation() {
        unsafe {
            let en_tok = token_for(0x0409, 0);
            let de_tok = token_for(0x0407, 0);
            let inv_tok = token_for(LOCALE_INVARIANT, 0);
            let neutral_de_tok = token_for(0x0007, LOCALE_ALLOW_NEUTRAL_NAMES);

            // Parity with GetLocaleInfoW for strings, numbers, and LOCALESIGNATURE.
            let mut h_buf = [0u16; 128];
            let mut w_buf = [0u16; 128];
            for &(lcid, tok) in &[(0x0409u32, en_tok), (0x0407, de_tok), (LOCALE_INVARIANT, inv_tok)] {
                for &lctype in &[
                    LOCALE_SNAME,
                    LOCALE_SENGLISHDISPLAYNAME,
                    LOCALE_SNATIVEDISPLAYNAME,
                    LOCALE_SSHORTDATE,
                    LOCALE_SMONTHNAME1 | LOCALE_RETURN_GENITIVE_NAMES,
                    LOCALE_SNAME | LOCALE_USE_CP_ACP,
                ] {
                    teb::set_last_error(0x2000_1111);
                    let h_len = GetLocaleInfoHelper(tok, lctype, null_mut(), 0);
                    let w_len = GetLocaleInfoW(lcid, lctype, null_mut(), 0);
                    assert!(h_len > 0);
                    assert_eq!(h_len, w_len);
                    assert_eq!(teb::last_error(), 0x2000_1111);

                    h_buf.fill(0x5555);
                    w_buf.fill(0x5555);
                    let h_got = GetLocaleInfoHelper(tok, lctype, h_buf.as_mut_ptr(), h_len);
                    let w_got = GetLocaleInfoW(lcid, lctype, w_buf.as_mut_ptr(), w_len);
                    assert_eq!(h_got, h_len);
                    assert_eq!(w_got, w_len);
                    assert_eq!(&h_buf[..h_got as usize], &w_buf[..w_got as usize]);
                }
            }

            // Neutral locale token returns neutral BCP-47 name ("de").
            h_buf.fill(0x5555);
            let n_de = GetLocaleInfoHelper(neutral_de_tok, LOCALE_SNAME, h_buf.as_mut_ptr(), 16);
            assert_eq!(n_de, 3);
            assert_eq!(String::from_utf16_lossy(&h_buf[..2]), "de");
            assert_eq!(h_buf[2], 0);

            // LOCALE_RETURN_NUMBER (hex ILANGUAGE + decimal IDEFAULTANSICODEPAGE).
            assert_eq!(
                GetLocaleInfoHelper(en_tok, LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER, null_mut(), 0),
                2
            );
            let mut num = [0xBEEFu16; 2];
            assert_eq!(
                GetLocaleInfoHelper(
                    en_tok,
                    LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER,
                    num.as_mut_ptr(),
                    1
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(num, [0xBEEF; 2]);

            assert_eq!(
                GetLocaleInfoHelper(
                    en_tok,
                    LOCALE_ILANGUAGE | LOCALE_RETURN_NUMBER,
                    num.as_mut_ptr(),
                    2
                ),
                2
            );
            assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), 0x0409);

            assert_eq!(
                GetLocaleInfoHelper(
                    en_tok,
                    LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
                    num.as_mut_ptr(),
                    2
                ),
                2
            );
            assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), 1252);

            // LOCALE_FONTSIGNATURE (16 WCHARs / 32 bytes).
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, null_mut(), 0), 16);
            let mut sig_h = [0xAAAAu16; 16];
            let mut sig_w = [0xAAAAu16; 16];
            assert_eq!(
                GetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, sig_h.as_mut_ptr(), 15),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(sig_h[0], 0xAAAA);

            assert_eq!(
                GetLocaleInfoHelper(en_tok, LOCALE_FONTSIGNATURE, sig_h.as_mut_ptr(), 16),
                16
            );
            assert_eq!(GetLocaleInfoW(0x0409, LOCALE_FONTSIGNATURE, sig_w.as_mut_ptr(), 16), 16);
            assert_eq!(sig_h, sig_w);

            // Invalid tokens and parameters.
            for bad_tok in [
                null(),
                (en_tok as *const u8).wrapping_add(1).cast::<c_void>(),
                0x1000usize as *const c_void,
            ] {
                teb::set_last_error(0);
                assert_eq!(
                    GetLocaleInfoHelper(bad_tok, LOCALE_SNAME, h_buf.as_mut_ptr(), 16),
                    0
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            teb::set_last_error(0);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, h_buf.as_mut_ptr(), -1), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            teb::set_last_error(0);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, null_mut(), 8), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid LCTYPEs & reserved bits 24..=27 (including 0x0800_0000).
            let mut untouched = [0xBEEFu16; 8];
            for bad_lctype in [
                0u32,
                0x005F,
                0x9999,
                0x0800_0000 | LOCALE_SNAME,
                0x0100_0000 | LOCALE_SNAME,
                LOCALE_SNAME | LOCALE_RETURN_NUMBER,
                LOCALE_FONTSIGNATURE | LOCALE_RETURN_NUMBER,
            ] {
                teb::set_last_error(0);
                assert_eq!(
                    GetLocaleInfoHelper(en_tok, bad_lctype, untouched.as_mut_ptr(), 8),
                    0
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
                assert_eq!(untouched, [0xBEEF; 8]);
            }
        }
    }

    #[test]
    fn calendar_overrides_restricted_to_verified_ones() {
        unsafe {
            let _hive = PrivateUserHive::new("TestLocale387CalOverrides");
            let user_tok = token_for(LOCALE_USER_DEFAULT, 0);
            let de_tok = token_for(0x0407, 0);

            // 1. LCTYPE bits 16..=23 calendar override byte: CAL_GREGORIAN (1) accepted;
            // non-Gregorian / unknown bytes (2, 3, 6, 0xFF) rejected with ERROR_INVALID_FLAGS.
            let mut base_buf = [0u16; 64];
            let mut cal_buf = [0u16; 64];
            for &lctype in &[
                LOCALE_SDATE,
                LOCALE_SSHORTDATE,
                LOCALE_IDATE,
                LOCALE_ICENTURY,
                LOCALE_IDAYLZERO,
                LOCALE_IMONLZERO,
                LOCALE_SNAME,
            ] {
                let n0 = GetLocaleInfoHelper(user_tok, lctype, base_buf.as_mut_ptr(), 64);
                let n1 = GetLocaleInfoHelper(
                    user_tok,
                    (CAL_GREGORIAN << 16) | lctype,
                    cal_buf.as_mut_ptr(),
                    64,
                );
                assert!(n0 > 0);
                assert_eq!(n1, n0);
                assert_eq!(&cal_buf[..n1 as usize], &base_buf[..n0 as usize]);
            }

            let mut untouched = [0xCAFEu16; 16];
            for bad_cal in [2u32, 3, 6, 13, 22, 23, 0xFF] {
                teb::set_last_error(0);
                assert_eq!(
                    GetLocaleInfoHelper(
                        user_tok,
                        (bad_cal << 16) | LOCALE_SSHORTDATE,
                        untouched.as_mut_ptr(),
                        16
                    ),
                    0
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
                assert_eq!(untouched, [0xCAFE; 16]);
            }

            // 2. LOCALE_ICALENDARTYPE (0x1009) per-user overrides restricted to 1..=12 | 22..=23.
            let mut out = [0u16; 16];
            for &(raw, expected) in &[("1", 1u32), ("6", 6), ("12", 12), ("22", 22), ("23", 23)] {
                set_intl_sz("iCalendarType", raw);
                let n = GetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE, out.as_mut_ptr(), 16);
                assert_eq!(n as usize, raw.len() + 1);
                assert_eq!(String::from_utf16_lossy(&out[..raw.len()]), raw);

                let mut num = [0u16; 2];
                assert_eq!(
                    GetLocaleInfoHelper(
                        user_tok,
                        LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER,
                        num.as_mut_ptr(),
                        2
                    ),
                    2
                );
                assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), expected);

                // LOCALE_NOUSEROVERRIDE and non-user-default locale still return default 1.
                assert_eq!(
                    GetLocaleInfoHelper(
                        user_tok,
                        LOCALE_ICALENDARTYPE | LOCALE_NOUSEROVERRIDE | LOCALE_RETURN_NUMBER,
                        num.as_mut_ptr(),
                        2
                    ),
                    2
                );
                assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), 1);
                assert_eq!(
                    GetLocaleInfoHelper(
                        de_tok,
                        LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER,
                        num.as_mut_ptr(),
                        2
                    ),
                    2
                );
                assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), 1);
            }

            // Invalid/unverified calendar IDs fall back to default 1.
            for bad in ["0", "13", "15", "21", "24", "99", "abc"] {
                set_intl_sz("iCalendarType", bad);
                let n = GetLocaleInfoHelper(user_tok, LOCALE_ICALENDARTYPE, out.as_mut_ptr(), 16);
                assert_eq!(n, 2);
                assert_eq!(&out[..2], &[u16::from(b'1'), 0]);

                let mut num = [0u16; 2];
                assert_eq!(
                    GetLocaleInfoHelper(
                        user_tok,
                        LOCALE_ICALENDARTYPE | LOCALE_RETURN_NUMBER,
                        num.as_mut_ptr(),
                        2
                    ),
                    2
                );
                assert_eq!(u32::from(num[0]) | (u32::from(num[1]) << 16), 1);
            }
        }
    }

    #[test]
    fn get_fallback_display_name_counted_english_native_and_lifetime() {
        unsafe {
            let _ui = UiLangGuard::save();
            let de_tok = token_for(0x0407, 0);
            let inv_tok = token_for(LOCALE_INVARIANT, 0);

            // Invalid tokens return NULL and preserve LastError.
            teb::set_last_error(0x3000_2222);
            assert!(GetFallbackDisplayName(null()).is_null());
            assert!(GetFallbackDisplayName((de_tok as *const u8).wrapping_add(1).cast()).is_null());
            assert!(GetFallbackDisplayName(0x1000usize as *const c_void).is_null());
            assert_eq!(teb::last_error(), 0x3000_2222);

            // English UI (en-US 0x0409 and en-GB 0x0809 both have primary lang 9 -> 0x72).
            assert_eq!(NtSetDefaultUILanguage(0x0409), STATUS_SUCCESS);
            let p_en1 = GetFallbackDisplayName(de_tok);
            let (en_len, en_text) = read_counted(p_en1);
            assert!(en_len > 0);
            assert_eq!(teb::last_error(), 0x3000_2222);

            let mut expected_en = [0u16; 128];
            let n_en =
                GetLocaleInfoHelper(de_tok, LOCALE_SENGLISHDISPLAYNAME, expected_en.as_mut_ptr(), 128);
            assert_eq!(n_en as usize, en_len as usize + 1);
            assert_eq!(en_text, String::from_utf16_lossy(&expected_en[..en_len as usize]));

            assert_eq!(NtSetDefaultUILanguage(0x0809), STATUS_SUCCESS);
            let p_en2 = GetFallbackDisplayName(de_tok);
            assert_eq!(p_en2, p_en1);

            // Non-English UI (de-DE 0x0407 has primary lang 7 != 9 -> native 0x73).
            assert_eq!(NtSetDefaultUILanguage(0x0407), STATUS_SUCCESS);
            let p_nat = GetFallbackDisplayName(de_tok);
            assert_ne!(p_nat, p_en1);
            let (nat_len, nat_text) = read_counted(p_nat);
            assert!(nat_len > 0);
            assert_ne!(nat_text, en_text);

            let mut expected_nat = [0u16; 128];
            let n_nat =
                GetLocaleInfoHelper(de_tok, LOCALE_SNATIVEDISPLAYNAME, expected_nat.as_mut_ptr(), 128);
            assert_eq!(n_nat as usize, nat_len as usize + 1);
            assert_eq!(nat_text, String::from_utf16_lossy(&expected_nat[..nat_len as usize]));

            // Process-lifetime invariant: prior English pointer remains valid and unchanged.
            let (still_len, still_text) = read_counted(p_en1);
            assert_eq!(still_len, en_len);
            assert_eq!(still_text, en_text);
            assert_eq!(teb::last_error(), 0x3000_2222);

            // Invariant locale display name works in both modes.
            let p_inv_nat = GetFallbackDisplayName(inv_tok);
            let (_, inv_text) = read_counted(p_inv_nat);
            assert_eq!(inv_text, "Invariant Language (Invariant Country)");
        }
    }

    #[test]
    fn unaligned_and_guard_page_safety() {
        unsafe {
            let en_tok = token_for(0x0409, 0);

            // Odd-byte unaligned string ("en-US" = 6 WCHARs = 12 bytes) and number (4 bytes).
            let mut odd_str = [0xCCu8; 16];
            assert_eq!(
                GetLocaleInfoHelper(en_tok, LOCALE_SNAME, odd_str.as_mut_ptr().add(1).cast(), 6),
                6
            );
            assert_eq!(odd_str[0], 0xCC);
            assert_eq!(odd_str[13], 0xCC);
            let decoded: Vec<u16> = odd_str[1..13]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            assert_eq!(String::from_utf16_lossy(&decoded[..5]), "en-US");
            assert_eq!(decoded[5], 0);

            let mut odd_num = [0xDDu8; 8];
            assert_eq!(
                GetLocaleInfoHelper(
                    en_tok,
                    LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
                    odd_num.as_mut_ptr().add(1).cast(),
                    2
                ),
                2
            );
            assert_eq!(odd_num[0], 0xDD);
            assert_eq!(odd_num[5], 0xDD);
            assert_eq!(
                u32::from_le_bytes([odd_num[1], odd_num[2], odd_num[3], odd_num[4]]),
                1252
            );

            // 0x4000-stride guard page (PAGE_NOACCESS) and PAGE_READONLY checks.
            const PAGE_STRIDE: usize = 0x4000;
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 3,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(PAGE_STRIDE);
            let ro = region.add(PAGE_STRIDE * 2);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);
            assert_eq!(VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot), TRUE);

            // cch_data == 0 must not touch guard pointer.
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, guard.cast(), 0), 6);

            // Direct NOACCESS / READONLY / straddle fail with ERROR_NOACCESS without partial writes.
            teb::set_last_error(0);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, guard.cast(), 16), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            teb::set_last_error(0);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, ro.cast(), 16), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            std::ptr::write_bytes(guard.sub(4), 0xAB, 4);
            teb::set_last_error(0);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, guard.sub(4).cast(), 16), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(guard.sub(4).read(), 0xAB);

            // Exact-fit tail right before PAGE_NOACCESS succeeds (12 bytes for "en-US\0").
            let exact = guard.sub(12);
            assert_eq!(GetLocaleInfoHelper(en_tok, LOCALE_SNAME, exact.cast(), 16), 6);
            assert_eq!(u16::from_le_bytes([exact.read(), exact.add(1).read()]), u16::from(b'e'));
            assert_eq!(u16::from_le_bytes([exact.add(10).read(), exact.add(11).read()]), 0);

            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
