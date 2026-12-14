//! Guest-local Windows 7 / Windows 8 `wer.dll` secondary parameter and
//! state-text report APIs.
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping (`OMAP_FROM_SRC`) and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and exact RSDS-matched `wer.pdb`
//! files:
//!
//! 1. **Windows 7 (`6.1.7600.16385`) x64 `wer.dll`** (`ImageBase 0x7ff73f80000`,
//!    `TimeDateStamp 0x4a5be081`, `SizeOfImage 0x7c000`, MSDL key
//!    `4A5BE0817c000`, SHA-256
//!    `914ad22d98975578bc14d821f72e8dfce24f2092f9c299d24ebbaf5408fe8b8b`;
//!    RSDS `wer.pdb` `73B967D92AC143868AFF9F21BDFA12A22`, SHA-256
//!    `2479a399bb7efc4fb52f04afcd019be105f7a596b49d9365ad558a26639748ef`):
//!    - `WerpAddSecondaryParameter` (ord `#9`, RVA `0x34b58`,
//!      `?WerpAddSecondaryParameter@@YAJPEAXPEBG1@Z`) ->
//!      `CReport::AddSecondaryParam` (`0x37390`), `CReport::ValidateParamLength`
//!      (`0x36904`), `CString::Replace` (`0x123c0`, `'&'` -> `'_'`),
//!      `CStringMap::AddToken` (`0x56c0`).
//!    - `WerpGetNumSecParams` (ord `#35`, RVA `0x32f3c`,
//!      `?WerpGetNumSecParams@@YAJPEAXPEAK@Z`): returns `E_FAIL` when report
//!      handle or output pointer is invalid; otherwise writes `m_SecParams.count`.
//!    - `WerpGetSecParamByIndex` (ord `#45`, RVA `0x32fac`,
//!      `?WerpGetSecParamByIndex@@YAJPEAXKPEAPEBG1@Z`) ->
//!      `CStringMap::GetTokenByIndex` (`0xef7c`): requires both output pointers
//!      non-NULL (`E_INVALIDARG`), returns `DISP_E_BADINDEX` (`0x8002000B`) on
//!      out-of-range index.
//!    - `WerpAddTextToReport` (ord `#10`, RVA `0x33800`,
//!      `?WerpAddTextToReport@@YAJPEAXPEBG1@Z`) -> `CStringMap::AddToken`
//!      (`0x56c0`) on `m_StateMap` (`CReport+0x9e8`), consumed by
//!      `WerpGetTextFromReport` (`0xc4a0`) and serialized by `CReport::ReadReport`
//!      (`0x76c0`) / `CReport::WriteReport` (`0x12458`) under `Sec[i]` / `State[i]`.
//!
//! 2. **Windows 8 (`6.2.9200.16384`) x64 `wer.dll`** (`ImageBase 0x180000000`,
//!    `TimeDateStamp 0x501081cc`, `SizeOfImage 0x6e000`, MSDL key
//!    `501081CC6e000`, SHA-256
//!    `88956fda549da91bfe914955450aae973460bc72870ea3c76b0a0c370b2d3d83`;
//!    RSDS `wer.pdb` `78387D764F934E009F06708FEB413F182`, SHA-256
//!    `83f65ac4406518be3e26ec8abad2acbb17a4426c6a5688d6e8daae286bd3f8d0`):
//!    - Identical ABI and semantics: `WerpAddSecondaryParameter` (ord `#10`,
//!      RVA `0xcf78` -> `0x13cb8`, `0x132b0`), `WerpGetNumSecParams` (ord `#34`,
//!      RVA `0xaf70`), `WerpGetSecParamByIndex` (ord `#44`, RVA `0xafe0` ->
//!      `0x46210`), `WerpAddTextToReport` (ord `#11`, RVA `0xbb80` -> `0x46100`
//!      on `CReport+0xb40`), `CReport::ReadReport` (`0x11bb4`, `L"Sec"` /
//!      `L"State"`), `WerpGetTextFromReport` (`0xbc50`).
//!
//! 3. **Windows 8.1 (`6.3.9600.17415`, MSDL `54503B1284000`)** removed all four
//!    exports while retaining `WerpGetTextFromReport` and `State[i]` loading.
//!
//! # Scope and limits
//! - Strictly guest-local: operates only on live `HREPORT` handles and
//!   guest-local `Report.wer` data loaded via `WerpLoadReport`, with bounded
//!   per-report ownership freed automatically on `WerReportCloseHandle`.
//! - All guest pointer reads/writes are checked and unaligned-safe.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ptr;

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, HANDLE, HRESULT, LPCWSTR, S_OK};

use super::{hresult_from_win32, wer_state, WER_MAX_PARAM_COUNT};

const DISP_E_BADINDEX: HRESULT = 0x8002_000Bu32 as i32;
const ERROR_PARAMETER_QUOTA_EXCEEDED: u32 = 1283; // 0x503

// Retail CReport::AddSecondaryParam & CReport::ValidateParamLength limits
// (Win7 0x373f4/0x3744b/0x36a3f; Win8 0x13d15/0x13d54/0x133e0).
const MAX_SEC_NAME_LEN: usize = 0x10; // 16 UTF-16 code units
const MAX_SEC_VALUE_LEN: usize = 0x20; // 32 UTF-16 code units
const MAX_TOTAL_PARAM_BUDGET: usize = 0x6B8; // 1720 UTF-16 code units

// Retail CString::Copy max length (Win8 0x27b0: cmpl $0x10000, %edi; ja E_INVALIDARG).
pub(super) const MAX_CSTRING_LEN: usize = 0x10000;

// Bounded per-report collection caps matching store58.rs.
const MAX_SEC_PARAMS: usize = 1024;
const MAX_STATE_ENTRIES: usize = 1024;

struct SecParamEntry {
    key_lc: String,
    name_w: Box<[u16]>,
    value_w: Box<[u16]>,
}

/// Per-report secondary parameter map owned by `WerReport`.
#[derive(Default)]
pub(super) struct SecParamExt {
    entries: Vec<SecParamEntry>,
}

impl SecParamExt {
    /// Populate `Sec[0..].Key` / `Sec[0..].Value` entries from a parsed
    /// `Report.wer` map (matching `CStringMap::ReadFromIniParser` at Win7
    /// `0x7800` / Win8 `0x4651c`: stops at the first absent or empty key).
    pub(super) fn load_from_kv(&mut self, kv: &HashMap<String, Vec<u16>>) {
        self.entries.clear();
        for idx in 0..MAX_SEC_PARAMS {
            let key_k = format!("sec[{idx}].key");
            let Some(key_v) = kv.get(&key_k).filter(|v| !v.is_empty()) else {
                break;
            };
            let val_k = format!("sec[{idx}].value");
            let val_v = kv.get(&val_k).map(|v| v.as_slice()).unwrap_or(&[]);
            self.entries.push(SecParamEntry {
                key_lc: wide_key_lower(key_v),
                name_w: units_to_boxed_z(key_v),
                value_w: units_to_boxed_z(val_v),
            });
        }
    }

    fn total_budget(&self) -> usize {
        let mut total = 1usize;
        for entry in &self.entries {
            let klen = entry.name_w.len().saturating_sub(1);
            let vlen = entry.value_w.len().saturating_sub(1);
            total = total
                .saturating_add(klen)
                .saturating_add(vlen)
                .saturating_add(2);
        }
        total
    }

    fn upsert(&mut self, name: &[u16], value: &[u16]) -> Result<(), HRESULT> {
        let key_lc = wide_key_lower(name);
        if let Some(existing) = self.entries.iter_mut().find(|e| e.key_lc == key_lc) {
            existing.value_w = units_to_boxed_z(value);
            return Ok(());
        }
        if self.entries.len() >= MAX_SEC_PARAMS {
            return Err(hresult_from_win32(ERROR_PARAMETER_QUOTA_EXCEEDED));
        }
        self.entries.push(SecParamEntry {
            key_lc,
            name_w: units_to_boxed_z(name),
            value_w: units_to_boxed_z(value),
        });
        Ok(())
    }
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

fn wide_units_bounded(p: LPCWSTR, max_chars: usize) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(p as usize, max_chars.saturating_add(1)).ok()?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if units.len() > max_chars {
        return None;
    }
    Some(units)
}

fn units_to_boxed_z(units: &[u16]) -> Box<[u16]> {
    let mut out = Vec::with_capacity(units.len() + 1);
    out.extend_from_slice(units);
    out.push(0);
    out.into_boxed_slice()
}

fn wide_key_lower(units: &[u16]) -> String {
    String::from_utf16_lossy(units).to_ascii_lowercase()
}

fn replace_amp_with_underscore(units: &mut [u16]) {
    for ch in units.iter_mut() {
        if *ch == b'&' as u16 {
            *ch = b'_' as u16;
        }
    }
}

fn sig_params_budget(
    params: &[Option<(Option<String>, String)>; WER_MAX_PARAM_COUNT as usize],
) -> usize {
    let mut total = 1usize;
    for slot in params {
        let Some((_, val)) = slot.as_ref() else {
            break;
        };
        let len = val.encode_utf16().count();
        if len == 0 {
            break;
        }
        total = total.saturating_add(len).saturating_add(1);
    }
    total
}

// ---------------------------------------------------------------------------
// Exported Win7/Win8 guest-local secondary parameter & state-text APIs
// ---------------------------------------------------------------------------

/// `WerpAddSecondaryParameter` (Win7 ord `#9`, RVA `0x34b58`; Win8 ord `#10`,
/// RVA `0xcf78`).
///
/// Validates handle, non-NULL UTF-16LE `pwszName` (`<= 16` code units) and
/// `pwszValue` (`<= 32` code units), checks total signature + secondary
/// parameter length budget (`<= 0x6B8` = 1720 code units, returning
/// `HRESULT_FROM_WIN32(ERROR_PARAMETER_QUOTA_EXCEEDED)` on overflow), replaces
/// all `'&'` with `'_'` in both strings, and inserts or case-insensitively
/// updates the report's secondary parameter map.
pub unsafe extern "win64" fn WerpAddSecondaryParameter(
    hReportHandle: HANDLE,
    pwszName: LPCWSTR,
    pwszValue: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let handle_key = hReportHandle as usize;
    {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.reports.contains_key(&handle_key) {
            return E_INVALIDARG;
        }
    }

    let Some(mut name_units) = wide_units_bounded(pwszName, MAX_SEC_NAME_LEN) else {
        return E_INVALIDARG;
    };
    let Some(mut val_units) = wide_units_bounded(pwszValue, MAX_SEC_VALUE_LEN) else {
        return E_INVALIDARG;
    };

    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&handle_key) else {
        return E_INVALIDARG;
    };

    let new_len = name_units.len().saturating_add(val_units.len());
    let total = sig_params_budget(&report.params)
        .saturating_add(report.sec_params.total_budget())
        .saturating_add(new_len);
    if total > MAX_TOTAL_PARAM_BUDGET {
        return hresult_from_win32(ERROR_PARAMETER_QUOTA_EXCEEDED);
    }

    replace_amp_with_underscore(&mut name_units);
    replace_amp_with_underscore(&mut val_units);

    match report.sec_params.upsert(&name_units, &val_units) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// `WerpGetNumSecParams` (Win7 ord `#35`, RVA `0x32f3c`; Win8 ord `#34`,
/// RVA `0xaf70`).
///
/// Writes the number of secondary parameters on `hReportHandle` into
/// `*pdwNumSecParams`. Returns `E_FAIL` (`0x80004005`) if `hReportHandle` is
/// invalid or `pdwNumSecParams` is NULL/unwritable.
pub unsafe extern "win64" fn WerpGetNumSecParams(
    hReportHandle: HANDLE,
    pdwNumSecParams: *mut u32,
) -> HRESULT {
    if hReportHandle.is_null() || !writable(pdwNumSecParams) {
        return E_FAIL;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_FAIL;
    };
    let count = report.sec_params.entries.len() as u32;
    ptr::write_unaligned(pdwNumSecParams, count);
    S_OK
}

/// `WerpGetSecParamByIndex` (Win7 ord `#45`, RVA `0x32fac`; Win8 ord `#44`,
/// RVA `0xafe0`).
///
/// Retrieves the `dwIndex`-th secondary parameter's NUL-terminated UTF-16LE
/// name and value pointers (owned by the report until overwritten or closed).
/// Both `ppwszName` and `ppwszValue` are required (`E_INVALIDARG`). Out-of-range
/// indices return `DISP_E_BADINDEX` (`0x8002000B`) without modifying outputs.
pub unsafe extern "win64" fn WerpGetSecParamByIndex(
    hReportHandle: HANDLE,
    dwIndex: u32,
    ppwszName: *mut LPCWSTR,
    ppwszValue: *mut LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() || !writable(ppwszName) || !writable(ppwszValue)
        || (ppwszName as usize).abs_diff(ppwszValue as usize) < std::mem::size_of::<LPCWSTR>()
    {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    let Some(entry) = report.sec_params.entries.get(dwIndex as usize) else {
        return DISP_E_BADINDEX;
    };
    let name_ptr = entry.name_w.as_ptr();
    let val_ptr = entry.value_w.as_ptr();
    ptr::write_unaligned(ppwszName, name_ptr);
    ptr::write_unaligned(ppwszValue, val_ptr);
    S_OK
}

/// `WerpAddTextToReport` (Win7 ord `#10`, RVA `0x33800`; Win8 ord `#11`,
/// RVA `0xbb80`).
///
/// Inserts or case-insensitively updates a state-text entry on `hReportHandle`
/// (the same `State` map queried by `WerpGetTextFromReport`).
/// - Invalid `hReportHandle` returns `E_INVALIDARG`.
/// - NULL, unreadable, or oversized (`> 0x10000` code units) `pwszKey`, or
///   unreadable/oversized non-NULL `pwszValue`, returns `E_FAIL`.
/// - NULL `pwszValue` clears the entry's value (`S_OK`; subsequent
///   `WerpGetTextFromReport` returns `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`).
/// - Exceeding the per-report state map cap (`1024`) returns `E_OUTOFMEMORY`.
pub unsafe extern "win64" fn WerpAddTextToReport(
    hReportHandle: HANDLE,
    pwszKey: LPCWSTR,
    pwszValue: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let handle_key = hReportHandle as usize;
    {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.reports.contains_key(&handle_key) {
            return E_INVALIDARG;
        }
    }

    let Some(key_units) = wide_units_bounded(pwszKey, MAX_CSTRING_LEN) else {
        return E_FAIL;
    };
    let val_opt = if pwszValue.is_null() {
        None
    } else {
        let Some(units) = wide_units_bounded(pwszValue, MAX_CSTRING_LEN) else {
            return E_FAIL;
        };
        Some(units)
    };
    let key_lc = wide_key_lower(&key_units);

    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&handle_key) else {
        return E_INVALIDARG;
    };

    match val_opt {
        None => {
            report.store.state_text.remove(&key_lc);
            S_OK
        }
        Some(val_units) => {
            // Bound total retained text as well as the number of entries.
            // Replacing a key recovers its previous storage.
            let retained = report.store.state_text.iter()
                .filter(|(key, _)| **key != key_lc)
                .map(|(key, value)| key.len() + value.len() * 2)
                .sum::<usize>();
            if retained + key_lc.len() + (val_units.len() + 1) * 2 > 4 * 1024 * 1024 {
                return E_OUTOFMEMORY;
            }
            if !report.store.state_text.contains_key(&key_lc)
                && report.store.state_text.len() >= MAX_STATE_ENTRIES
            {
                return E_OUTOFMEMORY;
            }
            report
                .store
                .state_text
                .insert(key_lc, units_to_boxed_z(&val_units));
            S_OK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerReportCloseHandle, WerReportCreate, WerReportSetParameter, WerpGetTextFromReport,
        WerpLoadReport, WER_REPORT_APPLICATION_CRASH,
    };
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW, WriteFile};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::err::ERROR_NOT_FOUND;
    use crate::types::{FALSE, INVALID_HANDLE_VALUE};

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

    fn utf16le_bom_bytes(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + text.len() * 2);
        out.extend_from_slice(&0xFEFFu16.to_le_bytes());
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    fn write_unaligned_wide(buf: &mut [u8], offset: usize, s: &str) -> LPCWSTR {
        let units = to_wide_z(s);
        let bytes_needed = units.len() * 2;
        assert!(offset + bytes_needed <= buf.len());
        for (i, u) in units.iter().enumerate() {
            let le = u.to_le_bytes();
            buf[offset + i * 2] = le[0];
            buf[offset + i * 2 + 1] = le[1];
        }
        unsafe { buf.as_ptr().add(offset) as LPCWSTR }
    }

    #[test]
    fn exports_present_in_wer_table() {
        for sym in [
            "WerpAddSecondaryParameter",
            "WerpGetNumSecParams",
            "WerpGetSecParamByIndex",
            "WerpAddTextToReport",
        ] {
            assert!(
                crate::lookup("wer.dll", sym).is_some(),
                "missing wer.dll!{sym}"
            );
        }
    }

    #[test]
    fn secondary_params_lifecycle_sanitization_update_and_quota() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h),
                S_OK
            );

            // Empty report count = 0; index 0 -> DISP_E_BADINDEX without touching outputs.
            let mut count = 0xDEADu32;
            assert_eq!(WerpGetNumSecParams(h, &mut count), S_OK);
            assert_eq!(count, 0);

            let sentinel = 0x1234usize as LPCWSTR;
            let mut out_k = sentinel;
            let mut out_v = sentinel;
            assert_eq!(
                WerpGetSecParamByIndex(h, 0, &mut out_k, &mut out_v),
                DISP_E_BADINDEX
            );
            assert_eq!(out_k, sentinel);
            assert_eq!(out_v, sentinel);

            // Exact max lengths (16 name, 32 value) + '&' -> '_' sanitization.
            let n16 = to_wide_z("0123456789&BCDEF");
            let v32 = to_wide_z("val&01234567890123456789012345&Z");
            assert_eq!(WerpAddSecondaryParameter(h, n16.as_ptr(), v32.as_ptr()), S_OK);

            // Length > 16 or > 32 rejected with E_INVALIDARG.
            let n17 = to_wide_z("0123456789ABCDEFG");
            let v33 = to_wide_z("012345678901234567890123456789012");
            let ok_v = to_wide_z("ok");
            let ok_k = to_wide_z("ok");
            assert_eq!(
                WerpAddSecondaryParameter(h, n17.as_ptr(), ok_v.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddSecondaryParameter(h, ok_k.as_ptr(), v33.as_ptr()),
                E_INVALIDARG
            );

            // Empty name & value are valid in retail Win7/Win8.
            let empty = to_wide_z("");
            assert_eq!(
                WerpAddSecondaryParameter(h, empty.as_ptr(), empty.as_ptr()),
                S_OK
            );

            assert_eq!(WerpGetNumSecParams(h, &mut count), S_OK);
            assert_eq!(count, 2);

            let mut k0: LPCWSTR = ptr::null();
            let mut v0: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSecParamByIndex(h, 0, &mut k0, &mut v0), S_OK);
            assert_eq!(from_wide(k0), "0123456789_BCDEF");
            assert_eq!(from_wide(v0), "val_01234567890123456789012345_Z");

            let mut k1: LPCWSTR = ptr::null();
            let mut v1: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSecParamByIndex(h, 1, &mut k1, &mut v1), S_OK);
            assert_eq!(from_wide(k1), "");
            assert_eq!(from_wide(v1), "");

            // Append another entry and verify earlier pointers remain stable.
            let k_alpha = to_wide_z("AlphaKey");
            let v_one = to_wide_z("One&1");
            assert_eq!(
                WerpAddSecondaryParameter(h, k_alpha.as_ptr(), v_one.as_ptr()),
                S_OK
            );
            assert_eq!(from_wide(k0), "0123456789_BCDEF");
            assert_eq!(from_wide(v0), "val_01234567890123456789012345_Z");

            // Case-insensitive overwrite updates value in place without bumping count
            // or changing original key casing / index.
            let k_alpha_lc = to_wide_z("alphakey");
            let v_two = to_wide_z("Two&2");
            assert_eq!(
                WerpAddSecondaryParameter(h, k_alpha_lc.as_ptr(), v_two.as_ptr()),
                S_OK
            );
            assert_eq!(WerpGetNumSecParams(h, &mut count), S_OK);
            assert_eq!(count, 3);
            let mut k2: LPCWSTR = ptr::null();
            let mut v2: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSecParamByIndex(h, 2, &mut k2, &mut v2), S_OK);
            assert_eq!(from_wide(k2), "AlphaKey");
            assert_eq!(from_wide(v2), "Two_2");

            assert_eq!(WerReportCloseHandle(h), S_OK);

            // Quota check: Sig params + Sec params exceeding 0x6B8 (1720) returns
            // HRESULT_FROM_WIN32(ERROR_PARAMETER_QUOTA_EXCEEDED) = 0x80070503.
            let mut hq: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut hq),
                S_OK
            );
            let big_sig_val = to_wide_z(&"S".repeat(170));
            for i in 0..WER_MAX_PARAM_COUNT {
                let pname = to_wide_z(&format!("P{i}"));
                assert_eq!(
                    WerReportSetParameter(hq, i, pname.as_ptr(), big_sig_val.as_ptr()),
                    S_OK
                );
            }
            // sig_budget = 1 + 10*(170 + 1) = 1711; sec_budget = 1;
            // adding 8 chars (1711 + 1 + 8 = 1720 <= 0x6B8) succeeds.
            let k_fit = to_wide_z("Fits");
            let v_fit = to_wide_z("1234");
            assert_eq!(
                WerpAddSecondaryParameter(hq, k_fit.as_ptr(), v_fit.as_ptr()),
                S_OK
            );
            // Now sec_budget = 1 + (4 + 4 + 2) = 11; 1711 + 11 + 2 = 1724 > 1720 -> quota exceeded.
            let k_over = to_wide_z("O");
            let v_over = to_wide_z("V");
            assert_eq!(
                WerpAddSecondaryParameter(hq, k_over.as_ptr(), v_over.as_ptr()),
                hresult_from_win32(ERROR_PARAMETER_QUOTA_EXCEEDED)
            );
            assert_eq!(WerReportCloseHandle(hq), S_OK);
        }
    }

    #[test]
    fn text_to_report_roundtrip_null_clear_and_cap() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h),
                S_OK
            );

            // Invalid handle vs valid handle with NULL key.
            let k1 = to_wide_z("BuildBranch");
            let v1 = to_wide_z("win8_rtm");
            assert_eq!(
                WerpAddTextToReport(ptr::null_mut(), k1.as_ptr(), v1.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddTextToReport(0x5745_9999usize as HANDLE, ptr::null(), ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(WerpAddTextToReport(h, ptr::null(), v1.as_ptr()), E_FAIL);

            // Positive add + case-insensitive read via WerpGetTextFromReport.
            assert_eq!(WerpAddTextToReport(h, k1.as_ptr(), v1.as_ptr()), S_OK);
            let k1_lc = to_wide_z("buildbranch");
            let mut out_v: LPCWSTR = ptr::null();
            assert_eq!(WerpGetTextFromReport(h, k1_lc.as_ptr(), &mut out_v), S_OK);
            assert_eq!(from_wide(out_v), "win8_rtm");

            // Overwrite in place.
            let v2 = to_wide_z("win7_sp1");
            assert_eq!(WerpAddTextToReport(h, k1_lc.as_ptr(), v2.as_ptr()), S_OK);
            assert_eq!(WerpGetTextFromReport(h, k1.as_ptr(), &mut out_v), S_OK);
            assert_eq!(from_wide(out_v), "win7_sp1");

            // NULL value succeeds (CString::Copy(NULL)) and clears value so
            // WerpGetTextFromReport reports ERROR_NOT_FOUND.
            assert_eq!(WerpAddTextToReport(h, k1.as_ptr(), ptr::null()), S_OK);
            assert_eq!(
                WerpGetTextFromReport(h, k1.as_ptr(), &mut out_v),
                hresult_from_win32(ERROR_NOT_FOUND)
            );

            // Oversized (> 0x10000) key/value fails with E_FAIL.
            let huge = to_wide_z(&"A".repeat(MAX_CSTRING_LEN + 1));
            assert_eq!(WerpAddTextToReport(h, huge.as_ptr(), v1.as_ptr()), E_FAIL);
            assert_eq!(WerpAddTextToReport(h, k1.as_ptr(), huge.as_ptr()), E_FAIL);

            // Bounded state-entry cap returns E_OUTOFMEMORY, while updating an
            // existing key at cap still succeeds.
            for i in 0..MAX_STATE_ENTRIES {
                let k = to_wide_z(&format!("K_{i}"));
                let v = to_wide_z("v");
                assert_eq!(WerpAddTextToReport(h, k.as_ptr(), v.as_ptr()), S_OK);
            }
            let k_extra = to_wide_z("K_overflow");
            assert_eq!(
                WerpAddTextToReport(h, k_extra.as_ptr(), v1.as_ptr()),
                E_OUTOFMEMORY
            );
            let k_zero = to_wide_z("k_0");
            assert_eq!(WerpAddTextToReport(h, k_zero.as_ptr(), v2.as_ptr()), S_OK);
            assert_eq!(WerpGetTextFromReport(h, k_zero.as_ptr(), &mut out_v), S_OK);
            assert_eq!(from_wide(out_v), "win7_sp1");

            assert_eq!(WerReportCloseHandle(h), S_OK);
        }
    }

    #[test]
    fn loaded_report_sec_and_state_roundtrip() {
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"C:\wer-param168");
            let wer_path_z = to_wide_z(r"C:\wer-param168\Report.wer");

            let content = concat!(
                "Version=1\r\n",
                "EventType=APPCRASH\r\n",
                "ReportType=2\r\n",
                "Sec[0].Key=LoadedKey0\r\n",
                "Sec[0].Value=LoadedVal0\r\n",
                "Sec[1].Key=LoadedKey1\r\n",
                "Sec[1].Value=LoadedVal1\r\n",
                "State[0].Key=LoadedState\r\n",
                "State[0].Value=InitialState\r\n",
            );
            let raw = utf16le_bom_bytes(content);
            let fh = CreateFileW(
                wer_path_z.as_ptr(),
                GENERIC_WRITE,
                0,
                ptr::null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_ne!(
                WriteFile(
                    fh,
                    raw.as_ptr().cast(),
                    raw.len() as u32,
                    &mut written,
                    ptr::null_mut()
                ),
                FALSE
            );
            assert_eq!(written as usize, raw.len());
            CloseHandle(fh);

            let mut h: HANDLE = ptr::null_mut();
            let hr = WerpLoadReport(ptr::null_mut(), wer_path_z.as_ptr(), &mut h, 0, FALSE);
            DeleteFileW(wer_path_z.as_ptr());
            assert_eq!(hr, S_OK);
            assert!(!h.is_null());

            let mut count = 0u32;
            assert_eq!(WerpGetNumSecParams(h, &mut count), S_OK);
            assert_eq!(count, 2);

            let mut k: LPCWSTR = ptr::null();
            let mut v: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSecParamByIndex(h, 0, &mut k, &mut v), S_OK);
            assert_eq!(from_wide(k), "LoadedKey0");
            assert_eq!(from_wide(v), "LoadedVal0");
            assert_eq!(WerpGetSecParamByIndex(h, 1, &mut k, &mut v), S_OK);
            assert_eq!(from_wide(k), "LoadedKey1");
            assert_eq!(from_wide(v), "LoadedVal1");

            // Mutate loaded report state text & secondary params.
            let st_k = to_wide_z("LoadedState");
            let st_v_new = to_wide_z("UpdatedState");
            let mut st_out: LPCWSTR = ptr::null();
            assert_eq!(WerpGetTextFromReport(h, st_k.as_ptr(), &mut st_out), S_OK);
            assert_eq!(from_wide(st_out), "InitialState");
            assert_eq!(
                WerpAddTextToReport(h, st_k.as_ptr(), st_v_new.as_ptr()),
                S_OK
            );
            assert_eq!(WerpGetTextFromReport(h, st_k.as_ptr(), &mut st_out), S_OK);
            assert_eq!(from_wide(st_out), "UpdatedState");

            let upd_k = to_wide_z("loadedkey0");
            let upd_v = to_wide_z("New&Val");
            assert_eq!(
                WerpAddSecondaryParameter(h, upd_k.as_ptr(), upd_v.as_ptr()),
                S_OK
            );
            assert_eq!(WerpGetSecParamByIndex(h, 0, &mut k, &mut v), S_OK);
            assert_eq!(from_wide(k), "LoadedKey0");
            assert_eq!(from_wide(v), "New_Val");

            assert_eq!(WerReportCloseHandle(h), S_OK);
        }
    }

    #[test]
    fn unaligned_and_invalid_pointer_safety() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, ptr::null(), &mut h),
                S_OK
            );

            // Odd-byte-aligned (+1) inputs and outputs across all four exports.
            let mut in_buf = [0u8; 256];
            let unaligned_name = write_unaligned_wide(&mut in_buf, 1, "Odd&Name");
            let unaligned_val = write_unaligned_wide(&mut in_buf, 65, "Odd&Value");
            let unaligned_tkey = write_unaligned_wide(&mut in_buf, 129, "OddTextKey");
            let unaligned_tval = write_unaligned_wide(&mut in_buf, 193, "OddTextVal");

            assert_eq!(
                WerpAddSecondaryParameter(h, unaligned_name, unaligned_val),
                S_OK
            );
            assert_eq!(WerpAddTextToReport(h, unaligned_tkey, unaligned_tval), S_OK);

            let mut out_raw = [0xAAu8; 64];
            let p_count = out_raw.as_mut_ptr().add(1) as *mut u32;
            let p_name = out_raw.as_mut_ptr().add(9) as *mut LPCWSTR;
            let p_val = out_raw.as_mut_ptr().add(25) as *mut LPCWSTR;
            let p_tval = out_raw.as_mut_ptr().add(41) as *mut LPCWSTR;

            assert_eq!(WerpGetNumSecParams(h, p_count), S_OK);
            assert_eq!(ptr::read_unaligned(p_count), 1);

            assert_eq!(WerpGetSecParamByIndex(h, 0, p_name, p_val), S_OK);
            assert_eq!(from_wide(ptr::read_unaligned(p_name)), "Odd_Name");
            assert_eq!(from_wide(ptr::read_unaligned(p_val)), "Odd_Value");
            assert_eq!(WerpGetSecParamByIndex(h, 0, p_name, p_name), E_INVALIDARG);
            assert_eq!(from_wide(ptr::read_unaligned(p_name)), "Odd_Name");

            assert_eq!(WerpGetTextFromReport(h, unaligned_tkey, p_tval), S_OK);
            assert_eq!(from_wide(ptr::read_unaligned(p_tval)), "OddTextVal");

            // Negative NULL / handle / unwritable / guard-page checks.
            let mut count = 0u32;
            let mut k: LPCWSTR = ptr::null();
            let mut v: LPCWSTR = ptr::null();
            assert_eq!(WerpGetNumSecParams(ptr::null_mut(), &mut count), E_FAIL);
            assert_eq!(WerpGetNumSecParams(h, ptr::null_mut()), E_FAIL);
            assert_eq!(
                WerpGetSecParamByIndex(ptr::null_mut(), 0, &mut k, &mut v),
                E_INVALIDARG
            );
            assert_eq!(
                WerpGetSecParamByIndex(h, 0, ptr::null_mut(), &mut v),
                E_INVALIDARG
            );
            assert_eq!(
                WerpGetSecParamByIndex(h, 0, &mut k, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddSecondaryParameter(ptr::null_mut(), unaligned_name, unaligned_val),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddSecondaryParameter(h, ptr::null(), unaligned_val),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddSecondaryParameter(h, unaligned_name, ptr::null()),
                E_INVALIDARG
            );

            // Guard-page & read-only page checks.
            let stride = 0x4000usize;
            let region = VirtualAlloc(
                ptr::null_mut(),
                stride * 3,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let ro_page = region;
            let rw_page = region.add(stride);
            let guard_page = region.add(stride * 2);

            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(ro_page as _, stride, PAGE_READONLY, &mut old_prot),
                FALSE
            );
            assert_ne!(
                VirtualProtect(guard_page as _, stride, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );

            // Unwritable output pointers must fail cleanly.
            assert_eq!(WerpGetNumSecParams(h, ro_page as *mut u32), E_FAIL);
            assert_eq!(
                WerpGetSecParamByIndex(h, 0, ro_page as *mut LPCWSTR, &mut v),
                E_INVALIDARG
            );
            assert_eq!(
                WerpGetSecParamByIndex(h, 0, &mut k, ro_page as *mut LPCWSTR),
                E_INVALIDARG
            );

            // Unterminated UTF-16 string abutting PAGE_NOACCESS guard page.
            let unterm = guard_page.sub(4);
            ptr::write_unaligned(unterm as *mut u16, b'X' as u16);
            ptr::write_unaligned(unterm.add(2) as *mut u16, b'Y' as u16);
            let _ = rw_page;
            assert_eq!(
                WerpAddSecondaryParameter(h, unterm as LPCWSTR, unaligned_val),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddSecondaryParameter(h, unaligned_name, unterm as LPCWSTR),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddTextToReport(h, unterm as LPCWSTR, unaligned_tval),
                E_FAIL
            );
            assert_eq!(
                WerpAddTextToReport(h, unaligned_tkey, unterm as LPCWSTR),
                E_FAIL
            );

            assert_ne!(VirtualFree(region as _, 0, MEM_RELEASE), FALSE);

            // Closed-handle rejection.
            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpGetNumSecParams(h, &mut count), E_FAIL);
            assert_eq!(WerpGetSecParamByIndex(h, 0, &mut k, &mut v), E_INVALIDARG);
            assert_eq!(
                WerpAddSecondaryParameter(h, unaligned_name, unaligned_val),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddTextToReport(h, unaligned_tkey, unaligned_tval),
                E_INVALIDARG
            );
        }
    }
}
