//! Guest-local Win64 `kernelbase.dll` per-user NLS override query exports
//! replacing Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `GetUserInfo` (Wine 12 `kernelbase.spec`: named-only `-`)
//! - `GetUserInfoWord` (Wine 12 `kernelbase.spec`: named-only `-`)
//!
//! # Static factual ABI evidence (Win10 19041 + Win11 24H2)
//! Verified via read-only static PE/PDB inspection and x86-64 disassembly
//! against retail Microsoft Windows 10 2004 and Windows 11 24H2 `kernelbase.dll`
//! (and corroborated on Windows 10 RTM):
//!
//! - Retail Windows 10 2004 x64 `kernelbase.dll` (`10.0.19041.207`, MSDL key
//!   `746C18662c7000`, SHA-256
//!   `936cda796a1abcefde1e199222c0ee1dfd7819b0e945996e18db1fc9d53e31ed`, PDB
//!   `kernelbase.pdb` `E263516A50F81139F4397835E939BB2C1`):
//!   - `GetUserInfo`: ord `#816`, RVA `0xcb0c0` -> forwards
//!     `(rcx, 0, rdx, r8, r9, [rsp+0x28])` to `GetUserOverrideString` (`0x22840`).
//!   - `GetUserInfoWord`: ord `#817`, RVA `0xcb0f0` -> tail-calls
//!     `(rcx, 0, rdx, r8)` to `GetUserOverrideWord` (`0x22c90`).
//!   - `OverrideDetails`: RVA `0x16ea90` (32 entries, `0x18` bytes each:
//!     `UNICODE_STRING*`, `NLS_USER_INFO` byte offset, `max_chars`).
//!   - `NlsUpdateCacheInfo`: RVA `0x32ea4`; `ReadSettingsCache`: RVA `0x768c8` /
//!     `0xb6e9c`; `NlsIsUserDefaultLocale`: RVA `0x62660` (compares `rcx` to
//!     `*(cache + 0x10)`).
//! - Retail Windows 11 24H2 x64 `kernelbase.dll` (`10.0.26100.863`, SHA-256
//!   `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`, PDB
//!   `kernelbase.pdb` `9C34960198865A83EA45CF820FF6F7AD1`):
//!   - `GetUserInfo`: ord `#878`, RVA `0x13e0a0` -> forwards identical 5-arg
//!     frame to `GetUserOverrideString` (`0x54610`).
//!   - `GetUserInfoWord`: ord `#879`, RVA `0x13e0d0` -> tail-calls identical
//!     3-arg frame to `GetUserOverrideWord` (`0x50af0`).
//!   - `OverrideDetails`: RVA `0x17f460` (all 32 value names, byte offsets
//!     `0x000..=0x4d8`, and `max_chars` are byte-for-byte identical to 19041).
//!   - `NlsUpdateCacheInfo`: RVA `0x4a480`; `ReadSettingsCache`: RVA `0x106f4a`;
//!     `NlsIsUserDefaultLocale`: RVA `0x50ca0` (compares `rcx` to
//!     `*(cache + 0x10)`).
//! - Also corroborated on Windows 10 RTM x64 (`10.0.10240.18485`, `GetUserInfo`
//!   `#718` RVA `0xa0b60`, `GetUserInfoWord` `#719` RVA `0xa0b90`, identical
//!   thunks).
//!
//! ## Exact Win64 ABI and semantics
//! - `BOOL WINAPI GetUserInfo(const void *pLocaleHash, SIZE_T fieldOffset, LPWSTR lpData, SIZE_T cchData, BOOL fCheckNonEmpty)`:
//!   1. Returns `FALSE` immediately without touching `lpData` if
//!      `fieldOffset == 0` or `cchData < 2`.
//!   2. Verifies `pLocaleHash` by pointer identity against the current
//!      user-default locale token (`kernel32::string::internal::NlsValidateLocale`),
//!      matching `NlsIsUserDefaultLocale`.
//!   3. Resolves corroborated `NLS_USER_INFO` string offsets (`0x0ac..=0x4bc`
//!      under `HKCU\Control Panel\International` and `0x4da` `Currencies` under
//!      `HKCU\Control Panel\International\🌎🌏🌍`) from guest-local per-user
//!      NLS registry overrides (the same keys written by `SetLocaleInfoW`).
//!   4. Writes a counted, NUL-terminated UTF-16LE string
//!      `[len_u16, chars..., 0u16]` into `lpData` when `cchData <= 0x7FFF_FFFF`
//!      and `cchData >= len + 2`. If `fCheckNonEmpty != 0` and the copied string
//!      is empty (`lpData[1] == 0`), returns `FALSE`.
//!   5. On any lookup, token, validation, or capacity failure after step 1,
//!      writes `0xFFFF` to `lpData[0]` and returns `FALSE`.
//!   6. Preserves `LastError`.
//!
//! - `BOOL WINAPI GetUserInfoWord(const void *pLocaleHash, SIZE_T fieldOffset, WORD *lpWord)`:
//!   1. Initializes `*lpWord = 0xFFFF`.
//!   2. If `fieldOffset != 0`, `pLocaleHash` matches the user-default locale
//!      token, and `fieldOffset` is a corroborated `NLS_USER_INFO` word offset
//!      (`0x4a4..=0x4ba`, `0x4d8`), reads the `REG_SZ` override from
//!      `HKCU\Control Panel\International` and parses `1..=3` ASCII decimal
//!      digits (`0..=999`) into `*lpWord`, returning `TRUE`.
//!   3. Otherwise leaves `*lpWord = 0xFFFF` and returns `FALSE`.
//!   4. Preserves `LastError`.
//!
//! # Scope and safety invariants
//! - Strictly guest-local: reads only guest-local `HKCU` registry state into a
//!   fixed stack buffer with zero host I/O, zero unbounded allocations, and
//!   zero callbacks.
//! - All guest writes go through `kernel32::guest::write` (checked page
//!   accessibility + unaligned writes).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::ptr::null_mut;

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::{guest, string};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, LPWSTR, TRUE};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

const LOCALE_USER_DEFAULT: u32 = 0x0400;
const SENTINEL_UNSET: u16 = 0xFFFF;
const SENTINEL_BYTES: [u8; 2] = SENTINEL_UNSET.to_le_bytes();
const MAX_CCH_DATA: usize = 0x7FFF_FFFF;

// Maximum valid OverrideDetails string slot is 81 WCHARs (79 chars + len + NUL ->
// 160 bytes in REG_SZ). A 256-byte fixed stack buffer bounds all registry reads.
const REG_READ_BUF_BYTES: usize = 256;

const INTL_KEY: &str = r"Control Panel\International";
const INTL_EXPLICIT_KEY: &str = r"Control Panel\International\🌎🌏🌍";

#[derive(Clone, Copy)]
enum StringFieldKind {
    /// Standard `OverrideDetails` string entry (`max_chars` total WCHARs in
    /// `NLS_USER_INFO`, holding `[len, chars..., 0]` so `len <= max_chars - 2`).
    Override {
        value_name: &'static str,
        max_len: usize,
    },
    /// `ReadSettingsCache` explicit 3-char ISO currency code at `0x4da`
    /// (`Control Panel\International\🌎🌏🌍\Currencies`, requires `len >= 3`,
    /// stores first 3 WCHARs).
    ExplicitCurrency3,
}

/// Corroborated `NLS_USER_INFO` string offsets (identical on Win10 19041.207
/// `OverrideDetails` RVA `0x16ea90` and Win11 26100.863 RVA `0x17f460`, plus
/// `ReadSettingsCache` `0x4da` on both builds). Offset `0x000` (`LocaleName`)
/// is intentionally unreachable because `GetUserInfo` rejects `field_offset == 0`.
fn lookup_string_field(field_offset: usize) -> Option<StringFieldKind> {
    use StringFieldKind::{ExplicitCurrency3, Override};
    let (value_name, max_chars) = match field_offset {
        0x0ac => ("sList", 5),
        0x0b6 => ("sDecimal", 5),
        0x0c0 => ("sThousand", 5),
        0x0ca => ("sGrouping", 11),
        0x0e0 => ("sNativeDigits", 12),
        0x0f8 => ("sMonDecimalSep", 5),
        0x102 => ("sMonThousandSep", 5),
        0x10c => ("sMonGrouping", 11),
        0x122 => ("sPositiveSign", 6),
        0x12e => ("sNegativeSign", 6),
        0x13a => ("sTimeFormat", 81),
        0x1dc => ("sShortTime", 81),
        0x27e => ("s1159", 16),
        0x29e => ("s2359", 16),
        0x2be => ("sShortDate", 81),
        0x360 => ("sYearMonth", 81),
        0x402 => ("sLongDate", 81),
        0x4bc => ("sCurrency", 14),
        0x4da => return Some(ExplicitCurrency3),
        _ => return None,
    };
    Some(Override {
        value_name,
        max_len: max_chars - 2,
    })
}

/// Corroborated `NLS_USER_INFO` word offsets (all 13 word entries in
/// `OverrideDetails`, identical on Win10 19041.207 and Win11 26100.863).
fn lookup_word_field(field_offset: usize) -> Option<&'static str> {
    Some(match field_offset {
        0x4a4 => "iCountry",
        0x4a6 => "iMeasure",
        0x4a8 => "iPaperSize",
        0x4aa => "iDigits",
        0x4ac => "iLZero",
        0x4ae => "iNegNumber",
        0x4b0 => "NumShape",
        0x4b2 => "iCurrDigits",
        0x4b4 => "iCurrency",
        0x4b6 => "iNegCurr",
        0x4b8 => "iFirstDayOfWeek",
        0x4ba => "iFirstWeekOfYear",
        0x4d8 => "iCalendarType",
        _ => return None,
    })
}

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

unsafe fn is_user_default_locale_hash(locale_hash: *const c_void) -> bool {
    if locale_hash.is_null() {
        return false;
    }
    let mut user_lcid = LOCALE_USER_DEFAULT;
    let user_token = string::internal::NlsValidateLocale(&mut user_lcid, 0);
    !user_token.is_null() && locale_hash == user_token.cast()
}

/// Read a raw `REG_SZ` value from guest-local `HKCU\<subkey>\<value_name>`,
/// enforcing `NlsUpdateCacheInfo`'s exact binary checks: `REG_SZ`, even byte
/// length `>= 2`, and trailing UTF-16 NUL terminator. Returns the code units
/// prior to the first NUL terminator.
unsafe fn read_reg_sz_units(subkey: &str, value_name: &str) -> Option<Vec<u16>> {
    let subkey_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKCU, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) != err::ERROR_SUCCESS {
        return None;
    }
    let value_w = to_wide_z(value_name);
    let mut reg_type: u32 = 0;
    let mut raw = [0u8; REG_READ_BUF_BYTES];
    let mut cb: u32 = raw.len() as u32;
    let rc = RegQueryValueExW(
        hkey,
        value_w.as_ptr(),
        null_mut(),
        &mut reg_type,
        raw.as_mut_ptr(),
        &mut cb,
    );
    let _ = RegCloseKey(hkey);

    if rc != err::ERROR_SUCCESS || reg_type != REG_SZ {
        return None;
    }
    let byte_len = cb as usize;
    if byte_len < 2 || byte_len > raw.len() || (byte_len & 1) != 0 {
        return None;
    }
    // Must end with a UTF-16 NUL terminator (matches NlsUpdateCacheInfo).
    let last_unit = u16::from_le_bytes([raw[byte_len - 2], raw[byte_len - 1]]);
    if last_unit != 0 {
        return None;
    }
    let payload_units = (byte_len / 2) - 1;
    let mut units = Vec::with_capacity(payload_units);
    for chunk in raw[..byte_len - 2].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(units)
}

/// Parse 1..=3 ASCII decimal digits into `u16` (`0..=999`), matching
/// `NlsUpdateCacheInfo` on both Win10 19041 (`0x330bf..0x33103`) and Win11
/// 26100 (`0x4a686..0x4a74f`).
fn parse_nls_override_word(units: &[u16]) -> Option<u16> {
    if units.is_empty() || units.len() > 3 {
        return None;
    }
    let mut acc: u16 = 0;
    for &u in units {
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&u) {
            return None;
        }
        acc = acc * 10 + (u - u16::from(b'0'));
    }
    Some(acc)
}

unsafe fn write_sentinel_fail(dst: *mut u16) -> BOOL {
    let _ = guest::write(dst, &SENTINEL_BYTES);
    FALSE
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/kernelbase.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `BOOL WINAPI GetUserInfo(const void *pLocaleHash, SIZE_T fieldOffset, LPWSTR lpData, SIZE_T cchData, BOOL fCheckNonEmpty)`
pub unsafe extern "win64" fn GetUserInfo(
    locale_hash: *const c_void,
    field_offset: usize,
    lp_data: LPWSTR,
    cch_data: usize,
    check_non_empty: BOOL,
) -> BOOL {
    let _preserve = LastErrorGuard::save();

    // Early exits before dereferencing `lp_data` (Win10 0x2286c..0x22883,
    // Win11 0x5465c..0x54670 + 0x54cc1).
    if field_offset == 0 || cch_data < 2 {
        return FALSE;
    }

    if !guest::writable(lp_data, 2) {
        return FALSE;
    }

    if cch_data > MAX_CCH_DATA || !is_user_default_locale_hash(locale_hash) {
        return write_sentinel_fail(lp_data);
    }

    let Some(field) = lookup_string_field(field_offset) else {
        return write_sentinel_fail(lp_data);
    };

    let units: Vec<u16> = match field {
        StringFieldKind::Override {
            value_name,
            max_len,
        } => {
            let Some(u) = read_reg_sz_units(INTL_KEY, value_name) else {
                return write_sentinel_fail(lp_data);
            };
            if u.len() > max_len {
                return write_sentinel_fail(lp_data);
            }
            u
        }
        StringFieldKind::ExplicitCurrency3 => {
            let Some(mut u) = read_reg_sz_units(INTL_EXPLICIT_KEY, "Currencies") else {
                return write_sentinel_fail(lp_data);
            };
            if u.len() < 3 {
                return write_sentinel_fail(lp_data);
            }
            u.truncate(3);
            u
        }
    };

    // Counted WCHAR format: `[len_u16, chars..., 0u16]` -> `units.len() + 2` WCHARs.
    let needed_wchars = units.len() + 2;
    if cch_data < needed_wchars {
        return write_sentinel_fail(lp_data);
    }

    let mut out_bytes = Vec::with_capacity(needed_wchars * 2);
    out_bytes.extend_from_slice(&(units.len() as u16).to_le_bytes());
    for &u in &units {
        out_bytes.extend_from_slice(&u.to_le_bytes());
    }
    out_bytes.extend_from_slice(&0u16.to_le_bytes());

    if guest::write(lp_data, &out_bytes).is_err() {
        return FALSE;
    }

    // Matches Win10 0x2297a..0x229b0 and Win11 0x547c5..0x5480f: when
    // `fCheckNonEmpty != 0`, an empty string (`lpData[1] == 0`) returns FALSE.
    if check_non_empty != 0 && units.is_empty() {
        return FALSE;
    }
    TRUE
}

/// `BOOL WINAPI GetUserInfoWord(const void *pLocaleHash, SIZE_T fieldOffset, WORD *lpWord)`
pub unsafe extern "win64" fn GetUserInfoWord(
    locale_hash: *const c_void,
    field_offset: usize,
    lp_word: *mut u16,
) -> BOOL {
    let _preserve = LastErrorGuard::save();

    // Matches Win10 0x22ccc and Win11 0x50b2c: always initialize `*lpWord = 0xFFFF`.
    if guest::write(lp_word, &SENTINEL_BYTES).is_err() {
        return FALSE;
    }

    if field_offset == 0 || !is_user_default_locale_hash(locale_hash) {
        return FALSE;
    }

    let Some(value_name) = lookup_word_field(field_offset) else {
        return FALSE;
    };

    let Some(units) = read_reg_sz_units(INTL_KEY, value_name) else {
        return FALSE;
    };

    let Some(val) = parse_nls_override_word(&units) else {
        return FALSE;
    };

    if guest::write(lp_word, &val.to_le_bytes()).is_err() {
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::string::{GetUserDefaultLCID, InvalidateNLSCache, SetLocaleInfoW};

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_DWORD: u32 = 4;

    const LOCALE_IMEASURE: u32 = 0x000D;
    const LOCALE_SDECIMAL: u32 = 0x000E;
    const LOCALE_IDIGITS: u32 = 0x0011;
    const LOCALE_ILZERO: u32 = 0x0012;
    const LOCALE_SCURRENCY: u32 = 0x0014;
    const LOCALE_SINTLSYMBOL: u32 = 0x0015;
    const LOCALE_INEGCURR: u32 = 0x001C;
    const LOCALE_SSHORTDATE: u32 = 0x001F;
    const LOCALE_SPOSITIVESIGN: u32 = 0x0050;
    const LOCALE_ICALENDARTYPE: u32 = 0x1009;
    const LOCALE_IFIRSTDAYOFWEEK: u32 = 0x100C;

    const OFF_SDECIMAL: usize = 0x0b6;
    const OFF_SPOSITIVESIGN: usize = 0x122;
    const OFF_SSHORTDATE: usize = 0x2be;
    const OFF_ICOUNTRY: usize = 0x4a4;
    const OFF_IMEASURE: usize = 0x4a6;
    const OFF_IDIGITS: usize = 0x4aa;
    const OFF_ILZERO: usize = 0x4ac;
    const OFF_INEGCURR: usize = 0x4b6;
    const OFF_IFIRSTDAYOFWEEK: usize = 0x4b8;
    const OFF_SCURRENCY: usize = 0x4bc;
    const OFF_ICALENDARTYPE: usize = 0x4d8;
    const OFF_CURRENCIES: usize = 0x4da;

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

    unsafe fn set_raw_intl_value(name: &str, reg_type: u32, bytes: &[u8]) {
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
        assert_eq!(
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                reg_type,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
    }

    unsafe fn delete_intl_value(name: &str) {
        let subkey = to_wide_z(INTL_KEY);
        let mut hkey: HANDLE = null_mut();
        assert_eq!(
            RegOpenKeyExW(HKCU, subkey.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey),
            err::ERROR_SUCCESS
        );
        let val_w = to_wide_z(name);
        assert_eq!(RegDeleteValueW(hkey, val_w.as_ptr()), err::ERROR_SUCCESS);
        assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
    }

    fn utf16_z_bytes(s: &str) -> Vec<u8> {
        to_wide_z(s)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[test]
    fn user_info_strings_words_edges_and_guard_pages() {
        unsafe {
            let _hive = PrivateUserHive::new("TestNls238UserOverrides");

            let mut def_lcid = LOCALE_USER_DEFAULT;
            let def_tok = string::internal::NlsValidateLocale(&mut def_lcid, 0).cast::<c_void>();
            assert!(!def_tok.is_null());

            let user_lcid = GetUserDefaultLCID();
            let mut other_lcid = if user_lcid == 0x0411 { 0x0407 } else { 0x0411 };
            let other_tok =
                string::internal::NlsValidateLocale(&mut other_lcid, 0).cast::<c_void>();
            assert!(!other_tok.is_null() && other_tok != def_tok);

            // 1. Early exits: field_offset == 0 or cch_data < 2 must not touch lp_data or LastError.
            teb::set_last_error(0x1357);
            let mut untouched = [0xBEEFu16; 4];
            assert_eq!(GetUserInfo(def_tok, 0, untouched.as_mut_ptr(), 4, 0), FALSE);
            assert_eq!(untouched, [0xBEEF; 4]);
            assert_eq!(GetUserInfo(def_tok, 0, null_mut(), 4, 0), FALSE);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, untouched.as_mut_ptr(), 0, 0),
                FALSE
            );
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, untouched.as_mut_ptr(), 1, 0),
                FALSE
            );
            assert_eq!(GetUserInfo(def_tok, OFF_SDECIMAL, null_mut(), 1, 0), FALSE);
            assert_eq!(untouched, [0xBEEF; 4]);
            assert_eq!(teb::last_error(), 0x1357);

            // 2. Absent overrides write 0xFFFF sentinel and return FALSE.
            let mut buf = [0x1234u16; 16];
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), buf.len(), 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            let mut word = 0x5678u16;
            assert_eq!(GetUserInfoWord(def_tok, OFF_IMEASURE, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);
            assert_eq!(teb::last_error(), 0x1357);

            // 3. Real SetLocaleInfoW per-user overrides reflected in GetUserInfo / GetUserInfoWord.
            let dec_w = to_wide_z(",");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, dec_w.as_ptr()),
                TRUE
            );
            let date_w = to_wide_z("yyyy-MM-dd");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SSHORTDATE, date_w.as_ptr()),
                TRUE
            );
            let iso_w = to_wide_z("EUR");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SINTLSYMBOL, iso_w.as_ptr()),
                TRUE
            );
            let cur_w = to_wide_z("\u{20AC}");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SCURRENCY, cur_w.as_ptr()),
                TRUE
            );
            let zero_w = to_wide_z("0");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IMEASURE, zero_w.as_ptr()),
                TRUE
            );
            let four_w = to_wide_z("4");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IDIGITS, four_w.as_ptr()),
                TRUE
            );
            let one_w = to_wide_z("1");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ILZERO, one_w.as_ptr()),
                TRUE
            );
            let twelve_w = to_wide_z("12");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_INEGCURR, twelve_w.as_ptr()),
                TRUE
            );
            let six_w = to_wide_z("6");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_IFIRSTDAYOFWEEK, six_w.as_ptr()),
                TRUE
            );
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ICALENDARTYPE, one_w.as_ptr()),
                TRUE
            );

            teb::set_last_error(0x2468);
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), buf.len(), 0),
                TRUE
            );
            assert_eq!(&buf[..3], &[1, u16::from(b','), 0]);
            assert_eq!(teb::last_error(), 0x2468);

            // Exact capacity boundary: "yyyy-MM-dd" (len 10) needs 12 WCHARs.
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SSHORTDATE, buf.as_mut_ptr(), 11, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SSHORTDATE, buf.as_mut_ptr(), 12, 0),
                TRUE
            );
            assert_eq!(buf[0], 10);
            assert_eq!(String::from_utf16_lossy(&buf[1..11]), "yyyy-MM-dd");
            assert_eq!(buf[11], 0);

            // Explicit Currencies (0x4da) and non-ASCII sCurrency (0x4bc).
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_CURRENCIES, buf.as_mut_ptr(), 5, 0),
                TRUE
            );
            assert_eq!(
                &buf[..5],
                &[3, u16::from(b'E'), u16::from(b'U'), u16::from(b'R'), 0]
            );

            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SCURRENCY, buf.as_mut_ptr(), 3, 1),
                TRUE
            );
            assert_eq!(&buf[..3], &[1, 0x20AC, 0]);

            // Word fields from SetLocaleInfoW.
            for (off, expected) in [
                (OFF_IMEASURE, 0u16),
                (OFF_IDIGITS, 4),
                (OFF_ILZERO, 1),
                (OFF_INEGCURR, 12),
                (OFF_IFIRSTDAYOFWEEK, 6),
                (OFF_ICALENDARTYPE, 1),
            ] {
                word = 0x7777;
                assert_eq!(GetUserInfoWord(def_tok, off, &mut word), TRUE);
                assert_eq!(word, expected);
            }
            assert_eq!(teb::last_error(), 0x2468);

            // 4. Empty string + check_non_empty (5th arg) semantics.
            let empty_w = to_wide_z("");
            assert_eq!(
                SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SPOSITIVESIGN, empty_w.as_ptr()),
                TRUE
            );
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SPOSITIVESIGN, buf.as_mut_ptr(), 2, 0),
                TRUE
            );
            assert_eq!(&buf[..2], &[0, 0]);
            buf.fill(0xAAAA);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SPOSITIVESIGN, buf.as_mut_ptr(), 2, 1),
                FALSE
            );
            assert_eq!(&buf[..2], &[0, 0]);

            // 5. Token mismatch, invalid/cross-type offsets, oversized cch_data.
            buf[0] = 0x1111;
            assert_eq!(
                GetUserInfo(other_tok, OFF_SDECIMAL, buf.as_mut_ptr(), 4, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            buf[0] = 0x1111;
            assert_eq!(
                GetUserInfo(null_mut(), OFF_SDECIMAL, buf.as_mut_ptr(), 4, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            buf[0] = 0x1111;
            assert_eq!(
                GetUserInfo(def_tok, OFF_IMEASURE, buf.as_mut_ptr(), 4, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            buf[0] = 0x1111;
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), 0x8000_0000, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);

            word = 0x2222;
            assert_eq!(GetUserInfoWord(other_tok, OFF_IMEASURE, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);
            word = 0x2222;
            assert_eq!(GetUserInfoWord(def_tok, 0, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);
            word = 0x2222;
            assert_eq!(GetUserInfoWord(def_tok, OFF_SDECIMAL, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);

            // 6. Registry validation: slot max length, 1..=3 digit bounds, bad types/NUL.
            set_raw_intl_value("sDecimal", REG_SZ, &utf16_z_bytes("1234"));
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), 8, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);
            set_raw_intl_value("sDecimal", REG_SZ, &utf16_z_bytes(".,;"));
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), 5, 0),
                TRUE
            );
            assert_eq!(
                &buf[..5],
                &[3, u16::from(b'.'), u16::from(b','), u16::from(b';'), 0]
            );

            set_raw_intl_value("iCountry", REG_SZ, &utf16_z_bytes("358"));
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, &mut word), TRUE);
            assert_eq!(word, 358);
            set_raw_intl_value("iCountry", REG_SZ, &utf16_z_bytes("999"));
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, &mut word), TRUE);
            assert_eq!(word, 999);
            for bad in ["", "1000", "12a", "-1", " 5"] {
                set_raw_intl_value("iCountry", REG_SZ, &utf16_z_bytes(bad));
                word = 0x3333;
                assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, &mut word), FALSE);
                assert_eq!(word, SENTINEL_UNSET);
            }
            set_raw_intl_value("iCountry", REG_DWORD, &1u32.to_le_bytes());
            word = 0x3333;
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);
            // Unterminated REG_SZ (missing trailing NUL) must be rejected.
            set_raw_intl_value("iCountry", REG_SZ, &u16::from(b'7').to_le_bytes());
            word = 0x3333;
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, &mut word), FALSE);
            assert_eq!(word, SENTINEL_UNSET);

            // Deleting override reverts cleanly.
            delete_intl_value("sDecimal");
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, buf.as_mut_ptr(), 5, 0),
                FALSE
            );
            assert_eq!(buf[0], SENTINEL_UNSET);

            // 7. Unaligned (odd-byte) output buffers with canary preservation.
            set_raw_intl_value("sDecimal", REG_SZ, &utf16_z_bytes(","));
            set_raw_intl_value("iCountry", REG_SZ, &utf16_z_bytes("42"));
            let mut odd_str = [0xCCu8; 8];
            assert_eq!(
                GetUserInfo(
                    def_tok,
                    OFF_SDECIMAL,
                    odd_str.as_mut_ptr().add(1).cast(),
                    3,
                    0
                ),
                TRUE
            );
            assert_eq!(odd_str[0], 0xCC);
            assert_eq!(odd_str[7], 0xCC);
            assert_eq!(u16::from_le_bytes([odd_str[1], odd_str[2]]), 1);
            assert_eq!(
                u16::from_le_bytes([odd_str[3], odd_str[4]]),
                u16::from(b',')
            );
            assert_eq!(u16::from_le_bytes([odd_str[5], odd_str[6]]), 0);

            let mut odd_word = [0xDDu8; 4];
            assert_eq!(
                GetUserInfoWord(def_tok, OFF_ICOUNTRY, odd_word.as_mut_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!(odd_word[0], 0xDD);
            assert_eq!(odd_word[3], 0xDD);
            assert_eq!(u16::from_le_bytes([odd_word[1], odd_word[2]]), 42);

            // 8. Guard-page / protection checks (0x4000 stride).
            const PAGE_STRIDE: usize = 0x4000;
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let mut old_prot: u32 = 0;
            let guard = region.add(PAGE_STRIDE);
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // Direct NOACCESS pointer fails safely and preserves LastError.
            teb::set_last_error(0x369C);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, guard.cast(), 4, 0),
                FALSE
            );
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, guard.cast()), FALSE);

            // Straddle across RW -> NOACCESS fails safely without partial writes.
            std::ptr::write_bytes(guard.sub(4), 0xAB, 4);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, guard.sub(4).cast(), 4, 0),
                FALSE
            );
            assert_eq!(guard.sub(4).read(), 0xAB);
            assert_eq!(
                GetUserInfoWord(def_tok, OFF_ICOUNTRY, guard.sub(1).cast()),
                FALSE
            );
            assert_eq!(guard.sub(1).read(), 0xAB);

            // Exact-fit tail right before NOACCESS succeeds.
            let tail_str = guard.sub(6);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, tail_str.cast(), 3, 0),
                TRUE
            );
            assert_eq!(
                u16::from_le_bytes([tail_str.read(), tail_str.add(1).read()]),
                1
            );
            let tail_word = guard.sub(2);
            assert_eq!(
                GetUserInfoWord(def_tok, OFF_ICOUNTRY, tail_word.cast()),
                TRUE
            );
            assert_eq!(
                u16::from_le_bytes([tail_word.read(), tail_word.add(1).read()]),
                42
            );
            assert_eq!(teb::last_error(), 0x369C);

            // PAGE_READONLY fails safely without mutating.
            assert_eq!(
                VirtualProtect(region.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            teb::set_last_error(0x48CE);
            assert_eq!(
                GetUserInfo(def_tok, OFF_SDECIMAL, region.cast(), 4, 0),
                FALSE
            );
            assert_eq!(GetUserInfoWord(def_tok, OFF_ICOUNTRY, region.cast()), FALSE);
            assert_eq!(teb::last_error(), 0x48CE);
            assert_eq!(VirtualFree(region.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
