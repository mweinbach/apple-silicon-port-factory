//! Retail Windows x64 `kernelbase.dll` guest-local NLS, locale, policy,
//! and NLS registry helper exports replacing Wine 12 stub rows in
//! `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p`, `-d --no-show-raw-insn --print-imm-hex`,
//! and `-s -j .rdata` against Microsoft x64 `kernelbase.dll`
//! (SHA-256 `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`):
//!
//! - `CheckGroupPolicyEnabled` (retail ordinal `#142`, RVA `0x56c00`):
//!   `BOOL WINAPI CheckGroupPolicyEnabled(LPCWSTR lpPolicyValue, BOOL bCheckUser)`.
//!   Reads `REG_DWORD` value `lpPolicyValue` under
//!   `HKLM\Software\Policies\Microsoft\Control Panel\International`
//!   (`0x180269838` + `0x180268af0`). If present with value `0` or `1`,
//!   machine policy decides (`0x180056dd3`: `cmpl $1, %edi; jbe`); otherwise
//!   when `bCheckUser != 0`, queries the same value under `HKCU`. Returns
//!   `TRUE` iff the winning `REG_DWORD` equals `1`, preserving LastError.
//!
//! - `InternalLcidToName` (retail ordinal `#958`, RVA `0x4c5a0`):
//!   `LPCWSTR WINAPI InternalLcidToName(LCID Locale, DWORD dwFlags)`.
//!   Resolves `LOCALE_INVARIANT` (`0x7f`) to static `L""`, special defaults
//!   (`0`, `0x400`, `0x800`, `0xc00`, `0x1000`, `0x1400`) to active defaults,
//!   and valid LCIDs to a stable process-lifetime NUL-terminated UTF-16 name
//!   pointer (`0x18004c78c`: `movq 0x20(%rbx), %rax`). When `dwFlags == 0`,
//!   neutral LCIDs resolve to their default specific locale (`0x18004c77b`);
//!   when `dwFlags != 0`, neutral names are preserved. Returns `NULL` for
//!   unknown LCIDs without mutating LastError.
//!
//! - `Internal_EnumSystemLocales` (retail ordinal `#964`, RVA `0xa40b0`):
//!   `BOOL WINAPI Internal_EnumSystemLocales(FARPROC lpLocaleEnumProc, DWORD dwFlags, BOOL fUnicode, BOOL fEx, LPARAM lParam, LPVOID lpReserved)`.
//!   Backed by `EnumSystemLocalesA` (`0xa3be0`), `EnumSystemLocalesW`
//!   (`0xa3980`), and `EnumSystemLocalesEx` (`0xa3c10`). Rejects null or
//!   non-executable callbacks (`ERROR_INVALID_PARAMETER`), rejects invalid
//!   non-Ex flags (`(flags & 3) == 3 || (flags & !7) != 0`) and invalid Ex
//!   flags (`(flags & !0x37) != 0`) with `ERROR_INVALID_FLAGS` (`0x3ec`).
//!   When `fEx != 0`, `dwFlags == 0` defaults to `0x37` (`LOCALE_ALL`) and
//!   dispatches wide `(LPWSTR, DWORD, LPARAM)` callbacks; when `fEx == 0`,
//!   dispatches 8-hex-digit LCID strings in wide (`fUnicode != 0`) or ANSI
//!   (`fUnicode == 0`).
//!
//! - `NlsCheckPolicy` (retail ordinal `#1113`, RVA `0x13e130`):
//!   `DWORD WINAPI NlsCheckPolicy(LPCWSTR lpPolicyValue, DWORD dwFlags)`.
//!   `0x100` calls `CheckGroupPolicyEnabled(lpPolicyValue, TRUE)` and maps
//!   `TRUE` to `ERROR_ACCESS_DISABLED_BY_POLICY` (`1260` = `0x4ec`) and
//!   `FALSE` to `ERROR_SUCCESS`; `0x101` checks machine-only (`FALSE`);
//!   `0x102` and `0x103` return `ERROR_SUCCESS`; all other values return
//!   `ERROR_INVALID_PARAMETER` (`87`). Preserves LastError.
//!
//! - `NlsDispatchAnsiEnumProc` (retail ordinal `#1114`, RVA `0x88270`):
//!   `BOOL WINAPI NlsDispatchAnsiEnumProc(LCID Locale, FARPROC pfnEnumProc, DWORD dwFlags, LPCWSTR pString1, LPCWSTR pString2, DWORD dwValue1, DWORD dwValue2, LONG_PTR lParam, DWORD dwVersion)`.
//!   Resolves the ANSI code page for `(Locale, dwFlags)` (`LOCALE_USE_CP_ACP`
//!   / `LOCALE_NOUSEROVERRIDE` bits `0x6000_0000` or `LOCALE_SYSTEM_DEFAULT`
//!   use `GetACP()`; otherwise queries `LOCALE_IDEFAULTANSICODEPAGE`, falling
//!   back to `GetACP()` for Unicode-only locales). Converts `pString1` and
//!   optional `pString2` via `WideCharToMultiByte` into private writable
//!   buffers alive across the callback, validates the executable callback
//!   slot, and dispatches the five retail calling shapes (`dwVersion` `0..=4`),
//!   returning `FALSE` without invoking the callback for `dwVersion >= 5`.
//!
//! - `NlsUpdateLocale` (retail ordinal `#1118`, RVA `0x57be0`):
//!   `DWORD WINAPI NlsUpdateLocale(LPCWSTR lpLocaleName, DWORD dwFlags)`.
//!   Rejects `NULL` name (`ERROR_INVALID_PARAMETER`) and `dwFlags == 0` or
//!   `dwFlags & !7 != 0` (`ERROR_INVALID_FLAGS`). Bit `0x1` validates a
//!   specific locale name (`ERROR_INVALID_NAME` = `0x7b` on empty, unknown,
//!   or neutral), updates guest `HKCU\Control Panel\International\LocaleName`,
//!   calls `NtSetDefaultLocale(TRUE, lcid)`, and resets stale user overrides
//!   when the locale changes. Bit `0x2` resets guest user overrides under
//!   `HKCU\Control Panel\International`. Bit `0x4` refreshes the guest-local
//!   NLS cache (no cross-process WNF or CSR broadcast). Preserves LastError.
//!
//! - `NlsUpdateSystemLocale` (retail ordinal `#1119`, RVA `0x13e180`):
//!   `DWORD WINAPI NlsUpdateSystemLocale(LPCWSTR lpLocaleName, DWORD dwFlags)`.
//!   Rejects `NULL` name (`ERROR_INVALID_PARAMETER`) and `dwFlags != 1`
//!   (`ERROR_INVALID_FLAGS`), converts `lpLocaleName` via
//!   `RtlLocaleNameToLcid`, rejects primary language ID `0`, calls
//!   `NtSetDefaultLocale(FALSE, lcid)`, and refreshes the guest NLS cache.
//!   Unlike retail's uninitialized-status error path at `0x18013e1e1`, failed
//!   `RtlLocaleNameToLcid`/`NtSetDefaultLocale` calls honestly return
//!   `RtlNtStatusToDosErrorNoTeb(status)`. Preserves LastError.
//!
//! - `OpenRegKey` (retail ordinal `#1145`, RVA `0x55200`):
//!   `NTSTATUS WINAPI OpenRegKey(PHANDLE phKey, LPCWSTR lpBaseKey, LPCWSTR lpSubKey, ACCESS_MASK DesiredAccess, DWORD dwFlags)`.
//!   Opens a guest registry key relative to `RtlOpenCurrentUser(MAXIMUM_ALLOWED)`
//!   when `lpBaseKey` is `NULL` or empty, or opens the concatenated NT path
//!   `lpBaseKey + lpSubKey` (bounded to 512 UTF-16 units including NUL,
//!   returning `STATUS_UNSUCCESSFUL` on overflow) via `NtOpenKey`, creating
//!   the key with `NtCreateKey` when `dwFlags & 0x2 != 0` and open fails.
//!   Clears `*phKey` on failure and preserves LastError.
//!
//! # Excluded exports and limitations
//! - `GetNamedLocaleHashNode`, `GetLocaleInfoHelper`, `NlsIsUserDefaultLocale`,
//!   `GetFallbackDisplayName`, `GetUserInfo`, `GetUserInfoWord`,
//!   `GetCPHashNode`, `NlsGetACPFromLocale`, `GetCalendar`, `GetPtrCalData`,
//!   `GetPtrCalDataArray`, and `GetEraNameCountedString` depend on Windows'
//!   private `LOCALE_HASH_NODE` / `CP_HASH_NODE` / `locale.nls` /
//!   `g_JapaneseEraTable` layouts and cannot reconcile token identity with
//!   existing `kernel32::string::internal::NlsValidateLocale` (`Record`) from
//!   a standalone submodule.
//! - `GetStringTableEntry` requires `winnlsres.dll` (absent from builtins).
//! - `SpecialMBToWC` is a retired 3-byte `xor eax, eax; ret` stub in retail.
//! - `InvalidateTzSpecificCache` and `NlsWriteEtwEvent` are absent from the
//!   verified retail `kernelbase.dll` export table.
//! - All state stays strictly process-local inside the guest runtime; no host
//!   registry, host locale, WNF, or cross-process CSR state is touched.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use crate::advapi32;
use crate::kernel32::guest;
use crate::kernel32::string;
use crate::kernel32::threadpool::valid_callback;
use crate::ntdll::{self, UNICODE_STRING};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, NTSTATUS, TRUE};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;

const REG_SZ: u32 = 1;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;

const ERROR_ACCESS_DISABLED_BY_POLICY: u32 = 1260;

const LOCALE_INVARIANT: u32 = 0x007f;
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;
const LOCALE_CUSTOM_DEFAULT: u32 = 0x0c00;
const LOCALE_CUSTOM_UNSPECIFIED: u32 = 0x1000;
const LOCALE_CUSTOM_UI_DEFAULT: u32 = 0x1400;

const LOCALE_ALLOW_NEUTRAL_NAMES: u32 = 0x0800_0000;
const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;
const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
const LOCALE_IDEFAULTANSICODEPAGE: u32 = 0x0000_1004;
const LOCALE_ALL: u32 = 0x0000_0037;

const POLICY_SUBKEY: &str = r"Software\Policies\Microsoft\Control Panel\International";
const INTL_SUBKEY: &str = r"Control Panel\International";
const INTL_WORLD_SUBKEY: &str = r"Control Panel\International\🌎🌏🌍";

const MAX_LOCALE_NAME_UNITS: usize = 128;
const MAX_POLICY_NAME_UNITS: usize = 512;
const MAX_REG_PATH_UNITS: usize = 512;
const MAX_ENUM_WIDE_UNITS: usize = 0x1_0000;

const OPEN_REG_KEY_CREATE_FLAG: u32 = 0x2;

/// User override value names under `HKCU\Control Panel\International` managed
/// by `kernel32::string::settings` and cleared on locale switch / override reset.
const USER_OVERRIDE_VALUES: &[&str] = &[
    "sList",
    "iMeasure",
    "sDecimal",
    "sThousand",
    "sGrouping",
    "iDigits",
    "iLZero",
    "sNativeDigits",
    "sCurrency",
    "sMonDecimalSep",
    "sMonThousandSep",
    "sMonGrouping",
    "iCurrDigits",
    "iCurrency",
    "iNegCurr",
    "sShortDate",
    "sLongDate",
    "s1159",
    "s2359",
    "sPositiveSign",
    "sNegativeSign",
    "sShortTime",
    "sTimeFormat",
    "sYearMonth",
    "iCalendarType",
    "iPaperSize",
    "iFirstDayOfWeek",
    "iFirstWeekOfYear",
    "iNegNumber",
    "NumShape",
];

static INVARIANT_EMPTY_NAME: [u16; 1] = [0];

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn new() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    _pad0: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    _pad1: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

const _: () = assert!(size_of::<ObjectAttributes>() == 48);

fn intern_locale_name(units_z: &[u16]) -> LPCWSTR {
    static NAMES: OnceLock<Mutex<BTreeMap<Vec<u16>, Box<[u16]>>>> = OnceLock::new();
    let table = NAMES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.get(units_z) {
        return existing.as_ptr();
    }
    let key = units_z.to_vec();
    let boxed: Box<[u16]> = units_z.to_vec().into_boxed_slice();
    let ptr = boxed.as_ptr();
    guard.insert(key, boxed);
    ptr
}

unsafe fn query_policy_dword(root: HANDLE, subkey: &[u16], value_name: &[u16]) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    let rc = advapi32::RegGetValueW(
        root,
        subkey.as_ptr(),
        value_name.as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut value as *mut u32).cast(),
        &mut bytes,
    );
    if rc == err::ERROR_SUCCESS && bytes == size_of::<u32>() as u32 {
        Some(value)
    } else {
        None
    }
}

unsafe fn code_page_for_locale(locale: u32, flags: u32) -> Result<u32, u32> {
    if (flags & (LOCALE_USE_CP_ACP | LOCALE_RETURN_NUMBER)) != 0 || locale == LOCALE_SYSTEM_DEFAULT
    {
        return Ok(string::GetACP());
    }
    let saved = teb::last_error();
    let mut cp_words = [0u16; 2];
    let n = string::GetLocaleInfoW(
        locale,
        LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER | LOCALE_NOUSEROVERRIDE,
        cp_words.as_mut_ptr(),
        2,
    );
    if n == 0 {
        teb::set_last_error(saved);
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    teb::set_last_error(saved);
    let cp = u32::from(cp_words[0]) | (u32::from(cp_words[1]) << 16);
    if cp == 0 {
        Ok(string::GetACP())
    } else {
        Ok(cp)
    }
}

unsafe fn wide_to_ansi_z(code_page: u32, units: &[u16]) -> Result<Vec<u8>, u32> {
    let mut src = Vec::with_capacity(units.len() + 1);
    src.extend_from_slice(units);
    src.push(0);
    let src_len = i32::try_from(src.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;

    let saved = teb::last_error();
    let needed = string::WideCharToMultiByte(
        code_page,
        0,
        src.as_ptr(),
        src_len,
        null_mut(),
        0,
        null(),
        null_mut(),
    );
    if needed <= 0 {
        teb::set_last_error(saved);
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut out = vec![0u8; needed as usize];
    let written = string::WideCharToMultiByte(
        code_page,
        0,
        src.as_ptr(),
        src_len,
        out.as_mut_ptr(),
        needed,
        null(),
        null_mut(),
    );
    teb::set_last_error(saved);
    if written <= 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    out.truncate(written as usize);
    if out.last().copied() != Some(0) {
        out.push(0);
    }
    Ok(out)
}

unsafe fn clear_user_locale_overrides() {
    let subkey = to_wide_z(INTL_SUBKEY);
    for &name in USER_OVERRIDE_VALUES {
        let val_w = to_wide_z(name);
        let _ = advapi32::RegDeleteKeyValueW(HKCU, subkey.as_ptr(), val_w.as_ptr());
    }
    let world = to_wide_z(INTL_WORLD_SUBKEY);
    let currencies = to_wide_z("Currencies");
    let _ = advapi32::RegDeleteKeyValueW(HKCU, world.as_ptr(), currencies.as_ptr());
}

unsafe fn read_optional_wide(ptr: LPCWSTR, limit: usize) -> Result<Option<Vec<u16>>, NTSTATUS> {
    if ptr.is_null() {
        return Ok(None);
    }
    match guest::wide(ptr, limit) {
        Ok(units) => Ok(Some(units)),
        Err(err::ERROR_NOACCESS) => Err(ntdll::STATUS_ACCESS_VIOLATION),
        Err(_) => Err(ntdll::STATUS_UNSUCCESSFUL),
    }
}

/// Retail `kernelbase.dll` `#142` (`CheckGroupPolicyEnabled`, RVA `0x56c00`).
pub unsafe extern "win64" fn CheckGroupPolicyEnabled(
    policy_name: LPCWSTR,
    check_user: BOOL,
) -> BOOL {
    let _guard = LastErrorGuard::new();
    let Ok(units) = guest::wide(policy_name, MAX_POLICY_NAME_UNITS) else {
        return FALSE;
    };
    let mut name_z = Vec::with_capacity(units.len() + 1);
    name_z.extend_from_slice(&units);
    name_z.push(0);
    let subkey = to_wide_z(POLICY_SUBKEY);

    if let Some(machine_val) = query_policy_dword(HKLM, &subkey, &name_z) {
        if machine_val <= 1 {
            return (machine_val == 1) as BOOL;
        }
    }
    if check_user != FALSE {
        if let Some(user_val) = query_policy_dword(HKCU, &subkey, &name_z) {
            return (user_val == 1) as BOOL;
        }
    }
    FALSE
}

/// Retail `kernelbase.dll` `#1113` (`NlsCheckPolicy`, RVA `0x13e130`).
pub unsafe extern "win64" fn NlsCheckPolicy(policy_name: LPCWSTR, flags: u32) -> u32 {
    let _guard = LastErrorGuard::new();
    match flags {
        0x100 => {
            if CheckGroupPolicyEnabled(policy_name, TRUE) != FALSE {
                ERROR_ACCESS_DISABLED_BY_POLICY
            } else {
                err::ERROR_SUCCESS
            }
        }
        0x101 => {
            if CheckGroupPolicyEnabled(policy_name, FALSE) != FALSE {
                ERROR_ACCESS_DISABLED_BY_POLICY
            } else {
                err::ERROR_SUCCESS
            }
        }
        0x102 | 0x103 => err::ERROR_SUCCESS,
        _ => err::ERROR_INVALID_PARAMETER,
    }
}

/// Retail `kernelbase.dll` `#958` (`InternalLcidToName`, RVA `0x4c5a0`).
pub unsafe extern "win64" fn InternalLcidToName(lcid: u32, flags: u32) -> LPCWSTR {
    let _guard = LastErrorGuard::new();
    if lcid == LOCALE_INVARIANT {
        return INVARIANT_EMPTY_NAME.as_ptr();
    }
    let resolved = match lcid {
        0 | LOCALE_USER_DEFAULT | LOCALE_CUSTOM_DEFAULT | LOCALE_CUSTOM_UNSPECIFIED => {
            string::GetUserDefaultLCID()
        }
        LOCALE_SYSTEM_DEFAULT => string::GetSystemDefaultLCID(),
        LOCALE_CUSTOM_UI_DEFAULT => u32::from(string::GetUserDefaultUILanguage()),
        other => other,
    };
    let lc_flags = if flags != 0 {
        LOCALE_ALLOW_NEUTRAL_NAMES
    } else {
        0
    };
    let mut buf = [0u16; 96];
    let len = string::LCIDToLocaleName(resolved, buf.as_mut_ptr(), buf.len() as i32, lc_flags);
    if len <= 0 {
        return null();
    }
    let count = (len as usize).min(buf.len());
    if buf[count - 1] != 0 {
        return null();
    }
    intern_locale_name(&buf[..count])
}

/// Retail `kernelbase.dll` `#964` (`Internal_EnumSystemLocales`, RVA `0xa40b0`).
pub unsafe extern "win64" fn Internal_EnumSystemLocales(
    callback: usize,
    flags: u32,
    unicode: BOOL,
    ex: BOOL,
    param: isize,
    _reserved: usize,
) -> BOOL {
    if !valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if ex == FALSE {
        if (flags & 0x3) == 0x3 || (flags & !0x7) != 0 {
            return guest::fail(err::ERROR_INVALID_FLAGS);
        }
        if unicode != FALSE {
            let proc: unsafe extern "win64" fn(*mut u16) -> BOOL = std::mem::transmute(callback);
            string::EnumSystemLocalesW(Some(proc), flags)
        } else {
            let proc: unsafe extern "win64" fn(*mut u8) -> BOOL = std::mem::transmute(callback);
            string::EnumSystemLocalesA(Some(proc), flags)
        }
    } else {
        let effective = if flags == 0 { LOCALE_ALL } else { flags };
        if (effective & !LOCALE_ALL) != 0 {
            return guest::fail(err::ERROR_INVALID_FLAGS);
        }
        let proc: unsafe extern "win64" fn(*mut u16, u32, isize) -> BOOL =
            std::mem::transmute(callback);
        string::EnumSystemLocalesEx(Some(proc), effective, param, null_mut())
    }
}

/// Retail `kernelbase.dll` `#1114` (`NlsDispatchAnsiEnumProc`, RVA `0x88270`).
pub unsafe extern "win64" fn NlsDispatchAnsiEnumProc(
    locale: u32,
    callback: usize,
    flags: u32,
    string1: LPCWSTR,
    string2: LPCWSTR,
    value1: u32,
    value2: u32,
    param: isize,
    version: u32,
) -> BOOL {
    if !valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let code_page = match code_page_for_locale(locale, flags) {
        Ok(cp) => cp,
        Err(code) => return guest::fail(code),
    };
    let w1 = match guest::wide(string1, MAX_ENUM_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return guest::fail(code),
    };
    let mut ansi1 = match wide_to_ansi_z(code_page, &w1) {
        Ok(v) => v,
        Err(code) => return guest::fail(code),
    };
    let mut ansi2 = if string2.is_null() {
        None
    } else {
        let w2 = match guest::wide(string2, MAX_ENUM_WIDE_UNITS) {
            Ok(v) => v,
            Err(code) => return guest::fail(code),
        };
        match wide_to_ansi_z(code_page, &w2) {
            Ok(v) => Some(v),
            Err(code) => return guest::fail(code),
        }
    };

    if version > 4 {
        return FALSE;
    }
    if !valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }

    let p1 = ansi1.as_mut_ptr() as u64;
    let p2 = ansi2.as_mut().map_or(0, |b| b.as_mut_ptr() as u64);
    let ret = match version {
        0 => crate::call_guest8(callback, p1, 0, 0, 0, 0, 0, 0, 0),
        1 => crate::call_guest8(callback, p1, u64::from(value1), 0, 0, 0, 0, 0, 0),
        2 => crate::call_guest8(
            callback,
            u64::from(value1),
            u64::from(value2),
            p1,
            param as u64,
            0,
            0,
            0,
            0,
        ),
        3 => crate::call_guest8(
            callback,
            u64::from(value1),
            p1,
            p2,
            u64::from(value2),
            param as u64,
            0,
            0,
            0,
        ),
        4 => crate::call_guest8(callback, p1, param as u64, 0, 0, 0, 0, 0, 0),
        _ => unreachable!(),
    };
    ret as BOOL
}

/// Retail `kernelbase.dll` `#1118` (`NlsUpdateLocale`, RVA `0x57be0`).
pub unsafe extern "win64" fn NlsUpdateLocale(locale_name: LPCWSTR, flags: u32) -> u32 {
    let _guard = LastErrorGuard::new();
    if locale_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if flags == 0 || (flags & !0x7) != 0 {
        return err::ERROR_INVALID_FLAGS;
    }
    let units = match guest::wide(locale_name, MAX_LOCALE_NAME_UNITS) {
        Ok(v) => v,
        Err(err::ERROR_NOACCESS) => return err::ERROR_NOACCESS,
        Err(_) => {
            return if (flags & 0x1) != 0 {
                err::ERROR_INVALID_NAME
            } else {
                err::ERROR_INVALID_PARAMETER
            };
        }
    };

    let mut reset_overrides = (flags & 0x2) != 0;
    if (flags & 0x1) != 0 {
        if units.is_empty() {
            return err::ERROR_INVALID_NAME;
        }
        let mut name_z = Vec::with_capacity(units.len() + 1);
        name_z.extend_from_slice(&units);
        name_z.push(0);

        let mut lcid = 0u32;
        let st = ntdll::RtlLocaleNameToLcid(name_z.as_ptr(), &mut lcid, 0);
        if st < 0 || (lcid & 0x3ff) == 0 {
            return err::ERROR_INVALID_NAME;
        }

        let mut canonical = [0u16; 96];
        let clen =
            string::LCIDToLocaleName(lcid, canonical.as_mut_ptr(), canonical.len() as i32, 0);
        let store_units: &[u16] = if clen > 0 && (clen as usize) <= canonical.len() {
            &canonical[..clen as usize]
        } else {
            &name_z
        };

        let prev = string::GetUserDefaultLCID();
        if prev != lcid {
            reset_overrides = true;
        }

        let subkey = to_wide_z(INTL_SUBKEY);
        let val_name = to_wide_z("LocaleName");
        let status = advapi32::RegSetKeyValueW(
            HKCU,
            subkey.as_ptr(),
            val_name.as_ptr(),
            REG_SZ,
            store_units.as_ptr().cast(),
            (store_units.len() * 2) as u32,
        );
        if status != err::ERROR_SUCCESS {
            return status;
        }

        let set_st = ntdll::NtSetDefaultLocale(1, lcid);
        if set_st < 0 {
            return ntdll::RtlNtStatusToDosErrorNoTeb(set_st);
        }
    }

    if reset_overrides {
        clear_user_locale_overrides();
    }
    let _ = string::InvalidateNLSCache();
    err::ERROR_SUCCESS
}

/// Retail `kernelbase.dll` `#1119` (`NlsUpdateSystemLocale`, RVA `0x13e180`).
pub unsafe extern "win64" fn NlsUpdateSystemLocale(locale_name: LPCWSTR, flags: u32) -> u32 {
    let _guard = LastErrorGuard::new();
    if locale_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if flags != 1 {
        return err::ERROR_INVALID_FLAGS;
    }
    let units = match guest::wide(locale_name, MAX_LOCALE_NAME_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut name_z = Vec::with_capacity(units.len() + 1);
    name_z.extend_from_slice(&units);
    name_z.push(0);

    let mut lcid = 0u32;
    let st = ntdll::RtlLocaleNameToLcid(name_z.as_ptr(), &mut lcid, 0);
    if st < 0 {
        return ntdll::RtlNtStatusToDosErrorNoTeb(st);
    }
    if (lcid & 0x3ff) == 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    let set_st = ntdll::NtSetDefaultLocale(0, lcid);
    if set_st < 0 {
        return ntdll::RtlNtStatusToDosErrorNoTeb(set_st);
    }
    let _ = string::InvalidateNLSCache();
    err::ERROR_SUCCESS
}

/// Retail `kernelbase.dll` `#1145` (`OpenRegKey`, RVA `0x55200`).
pub unsafe extern "win64" fn OpenRegKey(
    out_key: *mut HANDLE,
    base_key: LPCWSTR,
    sub_key: LPCWSTR,
    desired_access: u32,
    flags: u32,
) -> NTSTATUS {
    let _guard = LastErrorGuard::new();
    if out_key.is_null() || !guest::writable(out_key, size_of::<HANDLE>()) {
        return ntdll::STATUS_ACCESS_VIOLATION;
    }

    let base_opt = match read_optional_wide(base_key, MAX_REG_PATH_UNITS) {
        Ok(v) => v,
        Err(st) => {
            let _ = guest::write(out_key, &0usize.to_le_bytes());
            return st;
        }
    };
    let sub_opt = match read_optional_wide(sub_key, MAX_REG_PATH_UNITS) {
        Ok(v) => v,
        Err(st) => {
            let _ = guest::write(out_key, &0usize.to_le_bytes());
            return st;
        }
    };

    let mut root: HANDLE = null_mut();
    let mut path_units = Vec::new();
    match base_opt {
        Some(base) if !base.is_empty() => {
            path_units.extend_from_slice(&base);
            if let Some(sub) = sub_opt {
                path_units.extend_from_slice(&sub);
            }
            if path_units.len() >= MAX_REG_PATH_UNITS {
                let _ = guest::write(out_key, &0usize.to_le_bytes());
                return ntdll::STATUS_UNSUCCESSFUL;
            }
        }
        _ => {
            let st = ntdll::RtlOpenCurrentUser(MAXIMUM_ALLOWED, &mut root);
            if st < 0 {
                let _ = guest::write(out_key, &0usize.to_le_bytes());
                return st;
            }
            if let Some(sub) = sub_opt {
                if sub.len() >= MAX_REG_PATH_UNITS {
                    let _ = ntdll::NtClose(root);
                    let _ = guest::write(out_key, &0usize.to_le_bytes());
                    return ntdll::STATUS_UNSUCCESSFUL;
                }
                path_units.extend_from_slice(&sub);
            }
        }
    }

    let byte_len = match u16::try_from(path_units.len().saturating_mul(2)) {
        Ok(n) => n,
        Err(_) => {
            if !root.is_null() {
                let _ = ntdll::NtClose(root);
            }
            let _ = guest::write(out_key, &0usize.to_le_bytes());
            return ntdll::STATUS_UNSUCCESSFUL;
        }
    };
    let mut path_z = Vec::with_capacity(path_units.len() + 1);
    path_z.extend_from_slice(&path_units);
    path_z.push(0);

    let unicode = UNICODE_STRING {
        len: byte_len,
        max: byte_len.saturating_add(2),
        buf: path_z.as_mut_ptr(),
    };
    let oa = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        _pad0: 0,
        root_directory: root,
        object_name: &unicode,
        attributes: OBJ_CASE_INSENSITIVE,
        _pad1: 0,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };

    let mut opened: HANDLE = null_mut();
    let mut status = ntdll::NtOpenKey(
        &mut opened,
        desired_access,
        (&oa as *const ObjectAttributes).cast(),
    );
    if status < 0 && (flags & OPEN_REG_KEY_CREATE_FLAG) != 0 {
        let mut disposition = 0u32;
        status = ntdll::NtCreateKey(
            &mut opened,
            desired_access,
            (&oa as *const ObjectAttributes).cast(),
            0,
            null(),
            0,
            &mut disposition,
        );
    }
    if !root.is_null() {
        let _ = ntdll::NtClose(root);
    }

    if status < 0 {
        let _ = guest::write(out_key, &0usize.to_le_bytes());
        return status;
    }
    if guest::write(out_key, &(opened as usize).to_le_bytes()).is_err() {
        let _ = ntdll::NtClose(opened);
        return ntdll::STATUS_ACCESS_VIOLATION;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::nls_more::kernelbase::NlsGetCacheUpdateCount;
    use std::sync::atomic::{AtomicU32, Ordering};

    const KEY_READ: u32 = 0x0002_0019;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const REG_DWORD: u32 = 4;
    const LOCALE_SDECIMAL: u32 = 0x0000_000e;

    fn pack_unaligned_wide(s: &str) -> Vec<u8> {
        let units = to_wide_z(s);
        let mut raw = vec![0xA5u8; 1 + units.len() * 2 + 1];
        for (i, u) in units.into_iter().enumerate() {
            raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        raw
    }

    unsafe fn read_wide_z(ptr: LPCWSTR) -> String {
        let mut units = Vec::new();
        let mut i = 0usize;
        loop {
            let u = ptr.add(i).read_unaligned();
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16(&units).unwrap()
    }

    struct LocaleRestoreGuard {
        user_lcid: u32,
        sys_lcid: u32,
    }

    impl LocaleRestoreGuard {
        unsafe fn new() -> Self {
            Self {
                user_lcid: string::GetUserDefaultLCID(),
                sys_lcid: string::GetSystemDefaultLCID(),
            }
        }
    }

    impl Drop for LocaleRestoreGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = ntdll::NtSetDefaultLocale(1, self.user_lcid);
                let _ = ntdll::NtSetDefaultLocale(0, self.sys_lcid);
                clear_user_locale_overrides();
                let subkey = to_wide_z(INTL_SUBKEY);
                let val_name = to_wide_z("LocaleName");
                let _ = advapi32::RegDeleteKeyValueW(HKCU, subkey.as_ptr(), val_name.as_ptr());
                let _ = string::InvalidateNLSCache();
            }
        }
    }

    struct PolicyCleanup(&'static str);

    impl Drop for PolicyCleanup {
        fn drop(&mut self) {
            unsafe {
                let subkey = to_wide_z(POLICY_SUBKEY);
                let val = to_wide_z(self.0);
                let _ = advapi32::RegDeleteKeyValueW(HKLM, subkey.as_ptr(), val.as_ptr());
                let _ = advapi32::RegDeleteKeyValueW(HKCU, subkey.as_ptr(), val.as_ptr());
            }
        }
    }

    #[test]
    fn check_group_policy_and_nls_check_policy_honor_hklm_hkcu_precedence() {
        let _: unsafe extern "win64" fn(LPCWSTR, BOOL) -> BOOL = CheckGroupPolicyEnabled;
        let _: unsafe extern "win64" fn(LPCWSTR, u32) -> u32 = NlsCheckPolicy;

        const POLICY: &str = "TestRetail50PreventGeoChange";
        let _cleanup = PolicyCleanup(POLICY);

        unsafe {
            let subkey = to_wide_z(POLICY_SUBKEY);
            let name_raw = pack_unaligned_wide(POLICY);
            let name_odd = name_raw.as_ptr().add(1).cast::<u16>();

            // Absent in both HKLM and HKCU -> FALSE / ERROR_SUCCESS; preserves LastError.
            teb::set_last_error(777);
            assert_eq!(CheckGroupPolicyEnabled(name_odd, TRUE), FALSE);
            assert_eq!(CheckGroupPolicyEnabled(name_odd, FALSE), FALSE);
            assert_eq!(NlsCheckPolicy(name_odd, 0x100), err::ERROR_SUCCESS);
            assert_eq!(NlsCheckPolicy(name_odd, 0x101), err::ERROR_SUCCESS);
            assert_eq!(NlsCheckPolicy(name_odd, 0x102), err::ERROR_SUCCESS);
            assert_eq!(NlsCheckPolicy(name_odd, 0x103), err::ERROR_SUCCESS);
            assert_eq!(
                NlsCheckPolicy(name_odd, 0x0ff),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NlsCheckPolicy(name_odd, 0x104),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), 777);

            // Null / bad pointer safely returns FALSE.
            assert_eq!(CheckGroupPolicyEnabled(null(), TRUE), FALSE);
            assert_eq!(CheckGroupPolicyEnabled(1usize as LPCWSTR, TRUE), FALSE);

            // HKCU = 1 enables user check (0x100) but not machine-only check (0x101).
            let one = 1u32;
            let zero = 0u32;
            let two = 2u32;
            let val_w = to_wide_z(POLICY);
            assert_eq!(
                advapi32::RegSetKeyValueW(
                    HKCU,
                    subkey.as_ptr(),
                    val_w.as_ptr(),
                    REG_DWORD,
                    (&one as *const u32).cast(),
                    4
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(CheckGroupPolicyEnabled(name_odd, TRUE), TRUE);
            assert_eq!(CheckGroupPolicyEnabled(name_odd, FALSE), FALSE);
            assert_eq!(
                NlsCheckPolicy(name_odd, 0x100),
                ERROR_ACCESS_DISABLED_BY_POLICY
            );
            assert_eq!(NlsCheckPolicy(name_odd, 0x101), err::ERROR_SUCCESS);
            assert_eq!(NlsCheckPolicy(name_odd, 0x102), err::ERROR_SUCCESS);

            // HKLM = 0 overrides HKCU = 1 (machine precedence for values <= 1).
            assert_eq!(
                advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    val_w.as_ptr(),
                    REG_DWORD,
                    (&zero as *const u32).cast(),
                    4
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(CheckGroupPolicyEnabled(name_odd, TRUE), FALSE);
            assert_eq!(NlsCheckPolicy(name_odd, 0x100), err::ERROR_SUCCESS);

            // HKLM = 2 (> 1) falls through to HKCU when bCheckUser != 0.
            assert_eq!(
                advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    val_w.as_ptr(),
                    REG_DWORD,
                    (&two as *const u32).cast(),
                    4
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(CheckGroupPolicyEnabled(name_odd, TRUE), TRUE);
            assert_eq!(CheckGroupPolicyEnabled(name_odd, FALSE), FALSE);

            // HKLM = 1 enables both machine-only and user+machine checks.
            assert_eq!(
                advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    val_w.as_ptr(),
                    REG_DWORD,
                    (&one as *const u32).cast(),
                    4
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(CheckGroupPolicyEnabled(name_odd, FALSE), TRUE);
            assert_eq!(
                NlsCheckPolicy(name_odd, 0x101),
                ERROR_ACCESS_DISABLED_BY_POLICY
            );
            assert_eq!(teb::last_error(), 777);
        }
    }

    #[test]
    fn internal_lcid_to_name_handles_invariant_defaults_neutral_and_stability() {
        let _: unsafe extern "win64" fn(u32, u32) -> LPCWSTR = InternalLcidToName;

        unsafe {
            teb::set_last_error(555);
            let inv = InternalLcidToName(LOCALE_INVARIANT, 0);
            assert!(!inv.is_null());
            assert_eq!(read_wide_z(inv), "");

            let us1 = InternalLcidToName(0x0409, 0);
            let us2 = InternalLcidToName(0x0409, 0);
            assert!(!us1.is_null());
            assert_eq!(us1, us2);
            assert_eq!(read_wide_z(us1), "en-US");

            // Neutral LCID 0x0009 resolves to specific when flags == 0, neutral when flags != 0.
            let spec = InternalLcidToName(0x0009, 0);
            let neut = InternalLcidToName(0x0009, LOCALE_ALLOW_NEUTRAL_NAMES);
            assert!(!spec.is_null() && !neut.is_null());
            assert_eq!(read_wide_z(spec), "en-US");
            assert_eq!(read_wide_z(neut), "en");

            let user_def = InternalLcidToName(LOCALE_USER_DEFAULT, 0);
            let sys_def = InternalLcidToName(LOCALE_SYSTEM_DEFAULT, 0);
            assert!(!user_def.is_null() && !sys_def.is_null());
            assert!(!read_wide_z(user_def).is_empty());
            assert!(!read_wide_z(sys_def).is_empty());

            // Unknown LCID returns NULL without changing LastError.
            assert!(InternalLcidToName(0x0000_FFFF, 0).is_null());
            assert_eq!(teb::last_error(), 555);
        }
    }

    static ENUM_HITS: AtomicU32 = AtomicU32::new(0);
    static ENUM_EX_PARAM: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn enum_wide_stop_cb(
        text: u64,
        _a2: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let s = read_wide_z(text as LPCWSTR);
        if s.len() == 8 && u32::from_str_radix(&s, 16).is_ok() {
            ENUM_HITS.fetch_add(1, Ordering::Relaxed);
        }
        0 // stop after first item
    }

    unsafe extern "win64" fn enum_ansi_stop_cb(
        text: u64,
        _a2: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let s = crate::strings::from_ansi(text as *const u8);
        if s.len() == 8 && u32::from_str_radix(&s, 16).is_ok() {
            ENUM_HITS.fetch_add(1, Ordering::Relaxed);
        }
        0
    }

    unsafe extern "win64" fn enum_ex_stop_cb(
        name: u64,
        flags: u64,
        param: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let _ = read_wide_z(name as LPCWSTR);
        if flags != 0 {
            ENUM_HITS.fetch_add(1, Ordering::Relaxed);
            ENUM_EX_PARAM.store(param as u32, Ordering::Relaxed);
        }
        0
    }

    #[test]
    fn internal_enum_system_locales_validates_callbacks_flags_and_modes() {
        let _: unsafe extern "win64" fn(usize, u32, BOOL, BOOL, isize, usize) -> BOOL =
            Internal_EnumSystemLocales;

        unsafe {
            // Null & non-executable callbacks rejected.
            let stack_slot = 0u64;
            let non_exec = (&stack_slot as *const u64) as usize;
            assert_eq!(Internal_EnumSystemLocales(0, 1, TRUE, FALSE, 0, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                Internal_EnumSystemLocales(non_exec, 1, TRUE, FALSE, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid flag combinations rejected.
            let cb_w = enum_wide_stop_cb as *const () as usize;
            let cb_a = enum_ansi_stop_cb as *const () as usize;
            let cb_ex = enum_ex_stop_cb as *const () as usize;
            assert_eq!(
                Internal_EnumSystemLocales(cb_w, 0x3, TRUE, FALSE, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(
                Internal_EnumSystemLocales(cb_w, 0x8, TRUE, FALSE, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(
                Internal_EnumSystemLocales(cb_ex, 0x8, TRUE, TRUE, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);

            // Positive wide, ANSI, and Ex dispatch.
            ENUM_HITS.store(0, Ordering::Relaxed);
            assert_eq!(Internal_EnumSystemLocales(cb_w, 1, TRUE, FALSE, 0, 0), TRUE);
            assert_eq!(ENUM_HITS.load(Ordering::Relaxed), 1);

            ENUM_HITS.store(0, Ordering::Relaxed);
            assert_eq!(
                Internal_EnumSystemLocales(cb_a, 2, FALSE, FALSE, 0, 0),
                TRUE
            );
            assert_eq!(ENUM_HITS.load(Ordering::Relaxed), 1);

            ENUM_HITS.store(0, Ordering::Relaxed);
            ENUM_EX_PARAM.store(0, Ordering::Relaxed);
            assert_eq!(
                Internal_EnumSystemLocales(cb_ex, 0, TRUE, TRUE, 0x1357, 0),
                TRUE
            );
            assert_eq!(ENUM_HITS.load(Ordering::Relaxed), 1);
            assert_eq!(ENUM_EX_PARAM.load(Ordering::Relaxed), 0x1357);
        }
    }

    static DISPATCH_MASK: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn dispatch_v0_cb(
        s1: u64,
        _a2: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let bytes = std::ffi::CStr::from_ptr((s1 as *const u8).cast()).to_bytes();
        // "caf\u{00e9}" in CP1252 -> b"caf\xe9"
        if bytes == b"caf\xe9" {
            DISPATCH_MASK.fetch_or(1 << 0, Ordering::Relaxed);
            1
        } else {
            0
        }
    }

    unsafe extern "win64" fn dispatch_v1_cb(
        s1: u64,
        v1: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let bytes = std::ffi::CStr::from_ptr((s1 as *const u8).cast()).to_bytes();
        // "\u{65e5}\u{672c}" in CP932 (ja-JP) -> [0x93, 0xFA, 0x96, 0x7B]
        if bytes == [0x93, 0xFA, 0x96, 0x7B] && v1 == 42 {
            DISPATCH_MASK.fetch_or(1 << 1, Ordering::Relaxed);
            1
        } else {
            0
        }
    }

    unsafe extern "win64" fn dispatch_v2_cb(
        v1: u64,
        v2: u64,
        s1: u64,
        param: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let bytes = std::ffi::CStr::from_ptr((s1 as *const u8).cast()).to_bytes();
        if v1 == 7 && v2 == 0x0409 && bytes == b"00000409" && param == 0x1122_3344_5566 {
            DISPATCH_MASK.fetch_or(1 << 2, Ordering::Relaxed);
            1
        } else {
            0
        }
    }

    unsafe extern "win64" fn dispatch_v3_cb(
        v1: u64,
        s1: u64,
        s2: u64,
        v2: u64,
        param: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let b1 = std::ffi::CStr::from_ptr((s1 as *const u8).cast()).to_bytes();
        let b2 = std::ffi::CStr::from_ptr((s2 as *const u8).cast()).to_bytes();
        if v1 == 1 && b1 == b"1" && b2 == b"Western" && v2 == 1 && param == 0x2468 {
            DISPATCH_MASK.fetch_or(1 << 3, Ordering::Relaxed);
            1
        } else {
            0
        }
    }

    unsafe extern "win64" fn dispatch_v4_cb(
        s1: u64,
        param: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
        _a7: u64,
        _a8: u64,
    ) -> u64 {
        let b1 = std::ffi::CStr::from_ptr((s1 as *const u8).cast()).to_bytes();
        if b1 == b"0409" && param == 0x9988 {
            DISPATCH_MASK.fetch_or(1 << 4, Ordering::Relaxed);
            0 // propagate FALSE callback return
        } else {
            1
        }
    }

    #[test]
    fn nls_dispatch_ansi_enum_proc_covers_all_five_shapes_and_rejects_bad_inputs() {
        let _: unsafe extern "win64" fn(
            u32,
            usize,
            u32,
            LPCWSTR,
            LPCWSTR,
            u32,
            u32,
            isize,
            u32,
        ) -> BOOL = NlsDispatchAnsiEnumProc;

        unsafe {
            DISPATCH_MASK.store(0, Ordering::Relaxed);
            let cafe_raw = pack_unaligned_wide("caf\u{00e9}");
            let cafe_odd = cafe_raw.as_ptr().add(1).cast::<u16>();

            // Version 0: (LPSTR) in CP1252.
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v0_cb as *const () as usize,
                    0,
                    cafe_odd,
                    null(),
                    0,
                    0,
                    0,
                    0
                ),
                TRUE
            );

            // Version 1: (LPSTR, DWORD) in CP932 (ja-JP).
            let jp_raw = pack_unaligned_wide("\u{65e5}\u{672c}");
            let jp_odd = jp_raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0411,
                    dispatch_v1_cb as *const () as usize,
                    0,
                    jp_odd,
                    null(),
                    42,
                    0,
                    0,
                    1
                ),
                TRUE
            );

            // Version 2: (DWORD, DWORD, LPSTR, LONG_PTR).
            let s_lcid = to_wide_z("00000409");
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v2_cb as *const () as usize,
                    LOCALE_USE_CP_ACP,
                    s_lcid.as_ptr(),
                    null(),
                    7,
                    0x0409,
                    0x1122_3344_5566,
                    2
                ),
                TRUE
            );

            // Version 3: (DWORD, LPSTR, LPSTR, DWORD, LONG_PTR) with unaligned string2.
            let s_one = to_wide_z("1");
            let s_west_raw = pack_unaligned_wide("Western");
            let s_west_odd = s_west_raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v3_cb as *const () as usize,
                    0,
                    s_one.as_ptr(),
                    s_west_odd,
                    1,
                    1,
                    0x2468,
                    3
                ),
                TRUE
            );

            // Version 4: (LPSTR, LONG_PTR), propagating FALSE return.
            let s_ui = to_wide_z("0409");
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v4_cb as *const () as usize,
                    0,
                    s_ui.as_ptr(),
                    null(),
                    0,
                    0,
                    0x9988,
                    4
                ),
                FALSE
            );
            assert_eq!(DISPATCH_MASK.load(Ordering::Relaxed), 0x1F);

            // Unknown version (> 4) does not invoke callback and returns FALSE.
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v0_cb as *const () as usize,
                    0,
                    cafe_odd,
                    null(),
                    0,
                    0,
                    0,
                    5
                ),
                FALSE
            );

            // Invalid callback, invalid locale, and null/unmapped string pointers fail cleanly.
            let non_exec = (&s_ui as *const Vec<u16>) as usize;
            assert_eq!(
                NlsDispatchAnsiEnumProc(0x0409, 0, 0, cafe_odd, null(), 0, 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NlsDispatchAnsiEnumProc(0x0409, non_exec, 0, cafe_odd, null(), 0, 0, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0000_FFFF,
                    dispatch_v0_cb as *const () as usize,
                    0,
                    cafe_odd,
                    null(),
                    0,
                    0,
                    0,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v0_cb as *const () as usize,
                    0,
                    null(),
                    null(),
                    0,
                    0,
                    0,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NlsDispatchAnsiEnumProc(
                    0x0409,
                    dispatch_v0_cb as *const () as usize,
                    0,
                    usize::MAX as LPCWSTR,
                    null(),
                    0,
                    0,
                    0,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn nls_update_locale_and_system_locale_update_defaults_and_clear_overrides() {
        let _: unsafe extern "win64" fn(LPCWSTR, u32) -> u32 = NlsUpdateLocale;
        let _: unsafe extern "win64" fn(LPCWSTR, u32) -> u32 = NlsUpdateSystemLocale;

        unsafe {
            let _restore = LocaleRestoreGuard::new();
            teb::set_last_error(444);

            // Validation failures.
            let de_raw = pack_unaligned_wide("de-DE");
            let de_odd = de_raw.as_ptr().add(1).cast::<u16>();
            let fr_raw = pack_unaligned_wide("fr-FR");
            let fr_odd = fr_raw.as_ptr().add(1).cast::<u16>();
            let neutral = to_wide_z("en");
            let bogus = to_wide_z("xx-INVALID-99");
            let empty = [0u16];

            assert_eq!(NlsUpdateLocale(null(), 1), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NlsUpdateLocale(de_odd, 0), err::ERROR_INVALID_FLAGS);
            assert_eq!(NlsUpdateLocale(de_odd, 8), err::ERROR_INVALID_FLAGS);
            assert_eq!(NlsUpdateLocale(empty.as_ptr(), 1), err::ERROR_INVALID_NAME);
            assert_eq!(
                NlsUpdateLocale(neutral.as_ptr(), 1),
                err::ERROR_INVALID_NAME
            );
            assert_eq!(NlsUpdateLocale(bogus.as_ptr(), 1), err::ERROR_INVALID_NAME);
            assert_eq!(NlsUpdateLocale(1usize as LPCWSTR, 1), err::ERROR_NOACCESS);

            assert_eq!(
                NlsUpdateSystemLocale(null(), 1),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(NlsUpdateSystemLocale(fr_odd, 0), err::ERROR_INVALID_FLAGS);
            assert_eq!(NlsUpdateSystemLocale(fr_odd, 2), err::ERROR_INVALID_FLAGS);
            assert_eq!(
                NlsUpdateSystemLocale(bogus.as_ptr(), 1),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NlsUpdateSystemLocale(1usize as LPCWSTR, 1),
                err::ERROR_NOACCESS
            );

            // Set a custom decimal separator override, then switch locale via NlsUpdateLocale.
            let semi = to_wide_z(";");
            assert_eq!(
                string::SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, semi.as_ptr()),
                TRUE
            );
            let mut dec_buf = [0u16; 8];
            assert!(
                string::GetLocaleInfoW(
                    LOCALE_USER_DEFAULT,
                    LOCALE_SDECIMAL,
                    dec_buf.as_mut_ptr(),
                    8
                ) > 0
            );
            assert_eq!(read_wide_z(dec_buf.as_ptr()), ";");

            let count_before = NlsGetCacheUpdateCount();
            assert_eq!(NlsUpdateLocale(de_odd, 1), err::ERROR_SUCCESS);
            assert_eq!(string::GetUserDefaultLCID(), 0x0407);
            assert!(NlsGetCacheUpdateCount() > count_before);
            let user_name = InternalLcidToName(LOCALE_USER_DEFAULT, 0);
            assert!(!user_name.is_null());
            assert_eq!(read_wide_z(user_name), "de-DE");

            // Override was cleared on locale change and LocaleName was persisted in guest HKCU.
            assert!(
                string::GetLocaleInfoW(
                    LOCALE_USER_DEFAULT,
                    LOCALE_SDECIMAL,
                    dec_buf.as_mut_ptr(),
                    8
                ) > 0
            );
            assert_ne!(read_wide_z(dec_buf.as_ptr()), ";");
            let intl_key = to_wide_z(INTL_SUBKEY);
            let loc_val = to_wide_z("LocaleName");
            let mut reg_name = [0u16; 32];
            let mut reg_bytes = (reg_name.len() * 2) as u32;
            assert_eq!(
                advapi32::RegGetValueW(
                    HKCU,
                    intl_key.as_ptr(),
                    loc_val.as_ptr(),
                    2, // RRF_RT_REG_SZ
                    null_mut(),
                    reg_name.as_mut_ptr().cast(),
                    &mut reg_bytes,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(reg_name.as_ptr()), "de-DE");

            // Explicit override reset via flag 0x2 without changing locale.
            assert_eq!(
                string::SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, semi.as_ptr()),
                TRUE
            );
            assert!(
                string::GetLocaleInfoW(
                    LOCALE_USER_DEFAULT,
                    LOCALE_SDECIMAL,
                    dec_buf.as_mut_ptr(),
                    8
                ) > 0
            );
            assert_eq!(read_wide_z(dec_buf.as_ptr()), ";");
            assert_eq!(NlsUpdateLocale(de_odd, 2), err::ERROR_SUCCESS);
            assert!(
                string::GetLocaleInfoW(
                    LOCALE_USER_DEFAULT,
                    LOCALE_SDECIMAL,
                    dec_buf.as_mut_ptr(),
                    8
                ) > 0
            );
            assert_ne!(read_wide_z(dec_buf.as_ptr()), ";");

            // System locale update observable via GetSystemDefaultLCID & InternalLcidToName.
            assert_eq!(NlsUpdateSystemLocale(fr_odd, 1), err::ERROR_SUCCESS);
            assert_eq!(string::GetSystemDefaultLCID(), 0x040c);
            let sys_name = InternalLcidToName(LOCALE_SYSTEM_DEFAULT, 0);
            assert!(!sys_name.is_null());
            assert_eq!(read_wide_z(sys_name), "fr-FR");
            assert_eq!(teb::last_error(), 444);
        }
    }

    #[test]
    fn open_reg_key_opens_and_creates_guest_keys_with_unaligned_io() {
        let _: unsafe extern "win64" fn(*mut HANDLE, LPCWSTR, LPCWSTR, u32, u32) -> NTSTATUS =
            OpenRegKey;

        unsafe {
            teb::set_last_error(333);

            // Unwritable/null output handle pointer returns STATUS_ACCESS_VIOLATION.
            assert_eq!(
                OpenRegKey(null_mut(), null(), null(), KEY_READ, 0),
                ntdll::STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                OpenRegKey(1usize as *mut HANDLE, null(), null(), KEY_READ, 0),
                ntdll::STATUS_ACCESS_VIOLATION
            );

            let mut out_raw = [0xCCu8; 10];
            let out_odd = out_raw.as_mut_ptr().add(1).cast::<HANDLE>();

            // Open non-existent HKCU subkey without create flag -> fails and zeroes *phKey.
            let sub_raw = pack_unaligned_wide(r"Software\Retail50OpenRegKeyTest");
            let sub_odd = sub_raw.as_ptr().add(1).cast::<u16>();
            let st_missing = OpenRegKey(out_odd, null(), sub_odd, KEY_READ, 0);
            assert!(st_missing < 0);
            assert_eq!(out_odd.read_unaligned(), null_mut());
            assert_eq!((out_raw[0], out_raw[9]), (0xCC, 0xCC));

            // Create same HKCU subkey with flags = 2 (create).
            let st_create = OpenRegKey(out_odd, null(), sub_odd, KEY_ALL_ACCESS, 2);
            assert_eq!(st_create, ntdll::STATUS_SUCCESS);
            let created_h = out_odd.read_unaligned();
            assert!(!created_h.is_null());
            assert_eq!(ntdll::NtClose(created_h), ntdll::STATUS_SUCCESS);

            // Re-open with empty base_key L"" and flags = 0.
            let empty_base = [0u16];
            let st_open = OpenRegKey(out_odd, empty_base.as_ptr(), sub_odd, KEY_READ, 0);
            assert_eq!(st_open, ntdll::STATUS_SUCCESS);
            let reopened_h = out_odd.read_unaligned();
            assert!(!reopened_h.is_null());
            assert_eq!(ntdll::NtClose(reopened_h), ntdll::STATUS_SUCCESS);

            // Open HKLM via explicit NT prefix base_key + sub_key.
            let base_raw = pack_unaligned_wide(r"\Registry\Machine\");
            let base_odd = base_raw.as_ptr().add(1).cast::<u16>();
            let hklm_sub_raw = pack_unaligned_wide(r"Software\Retail50OpenRegKeyHklm");
            let hklm_sub_odd = hklm_sub_raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                OpenRegKey(out_odd, base_odd, hklm_sub_odd, KEY_ALL_ACCESS, 2),
                ntdll::STATUS_SUCCESS
            );
            let hklm_h = out_odd.read_unaligned();
            assert!(!hklm_h.is_null());
            assert_eq!(ntdll::NtClose(hklm_h), ntdll::STATUS_SUCCESS);

            // Clean up created guest keys.
            let hkcu_del = to_wide_z(r"Software\Retail50OpenRegKeyTest");
            let hklm_del = to_wide_z(r"Software\Retail50OpenRegKeyHklm");
            let _ = advapi32::RegDeleteKeyExW(HKCU, hkcu_del.as_ptr(), 0, 0);
            let _ = advapi32::RegDeleteKeyExW(HKLM, hklm_del.as_ptr(), 0, 0);

            // Overflowing > 511 WCHAR path returns STATUS_UNSUCCESSFUL.
            let long_path = vec![b'A' as u16; 520]
                .into_iter()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>();
            assert_eq!(
                OpenRegKey(out_odd, long_path.as_ptr(), null(), KEY_READ, 0),
                ntdll::STATUS_UNSUCCESSFUL
            );
            assert_eq!(out_odd.read_unaligned(), null_mut());
            assert_eq!((out_raw[0], out_raw[9]), (0xCC, 0xCC));
            assert_eq!(teb::last_error(), 333);
        }
    }
}
