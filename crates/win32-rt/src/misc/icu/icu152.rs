//! Windows `icu.dll` grouping-letter and NLS-ICU sorting adapter exports
//! replacing the 6 Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `CloseDefaultICUGroupingLetters` (ord `#1`, RVA `0x409e0`)
//! - `GetDefaultICUGroupingLetters` (ord `#2`, RVA `0x40a40`)
//! - `GetICUGroupingLetter` (ord `#3`, RVA `0x40d90`)
//! - `SortCloseHandle` (ord `#4`, RVA `0x40720`)
//! - `SortGetHandle` (ord `#5`, RVA `0x40740`)
//! - `SortGetSearchKey` (ord `#6`, RVA `0x40760`)
//!
//! # Static factual ABI evidence
//! Verified via read-only `llvm-objdump -d --x86-asm-syntax=intel`, PE `.rdata`/`.data`
//! inspection, and CodeView `S_PUB32` inspection against:
//! - Microsoft Windows 11 x64 `icu.dll` (`68, 2, 0, 6`, MSDL key `382CABC626a000`,
//!   SHA-256 `4da5cda6bbe91ba735bb5d6cccab61105b9d8b775cb765adf22fc8c07bd8af09`,
//!   PDB `icu.pdb` `F0CD11B08B42B115E9FDFEF50FC1E78E1` SHA-256
//!   `375cc43e7c884a4b10d6886c6791d64f7020c2cc38b6f61b3542b1b56c5a89d0`), and
//! - Retail Windows 11 x64 `kernelbase.dll` (`10.0.26100.863`, MSDL key
//!   `6BAD3CA639f000`, PDB `kernelbase.pdb` `9C34960198865A83EA45CF820FF6F7AD1`),
//!   which resolves `SortGetHandle`/`SortCloseHandle` in
//!   `CreateSortVersionDllTableEntry` (`0xc44d0`) and dispatches through
//!   `sorting_handle` callbacks (e.g., `IsNLSDefinedString` `0x10d3f4` calling
//!   `[rax + 0x100]`).
//!
//! ## Grouping letters (`onecore\base\globalization\icu\source\combined\icugroupingletters.cpp`)
//! - `HRESULT WINAPI GetDefaultICUGroupingLetters(PCWSTR localeName, ICU_GROUPING_LETTER **outLetters, int *outCount)`:
//!   - Zeroes `*outLetters = NULL`, `*outCount = 0`.
//!   - `ConvertLocaleName<255>` (`0x4076c`): `NULL` or `L""` maps to `""` (root);
//!     otherwise requires `wcsnlen(localeName, 85) < 85` and every UTF-16 unit `<= 0x7f`,
//!     else returns `E_INVALIDARG` (`0x80070057`).
//!   - Constructs `icu::AlphabeticIndex(loc)`, sets underflow label (`+0xd0`) to `"!"` (`U+0021`),
//!     and builds its `ImmutableIndex`.
//!   - Allocates an array of `count` 32-byte (`0x20`) entries (`+0x00: u32 = 0`,
//!     `+0x08: *mut u16` NUL-terminated UTF-16 label, `+0x10: 0`, `+0x18: 0`)
//!     owned by `icu.dll` and released by `CloseDefaultICUGroupingLetters`.
//! - `void WINAPI CloseDefaultICUGroupingLetters(ICU_GROUPING_LETTER *letters, int count)`:
//!   - For `i in 0..count`, frees `letters[i].letter` (`+0x08`), then frees `letters`.
//! - `HRESULT WINAPI GetICUGroupingLetter(PCWSTR localeName, PCWSTR input, LPWSTR *outLabel1, LPWSTR *outLabel2)`:
//!   - Zeroes any non-NULL `*outLabel1` / `*outLabel2`.
//!   - Validates `localeName` with `ConvertLocaleName<255>`, constructs the same
//!     `AlphabeticIndex` with underflow label `"!"`, looks up the bucket for
//!     `UnicodeString((UChar32)input[0])` (`0x40f38: movzx edx, word ptr [rdi]`),
//!     and copies the bucket's label into `CoTaskMemAlloc`-allocated UTF-16 buffers
//!     for each non-NULL out-pointer (freeing `*outLabel1` if the second allocation fails).
//!
//! ## NLS-ICU sorting adapter (`IcuSortingAdapter`)
//! - `PSORTING_HANDLE WINAPI SortGetHandle(PCWSTR lpLocaleName, PNLSVERSIONINFO lpVersion, DWORD dwReserved)`:
//!   - Rejects `dwReserved != 0` with `SetLastError(ERROR_INVALID_FLAGS)` (`1004`), returns `NULL`.
//!   - Reads `guidCustomVersion` at `lpVersion + 0x10` when `lpVersion != NULL && lpVersion->dwNLSVersionInfoSize >= 0x20`;
//!     non-zero GUID indexes the 109-entry `c_icuCollationNameToGuidIncrementJumplist` (`0x24c470`)
//!     by `guid.Data1 < 0x6d` (else `ERROR_INVALID_PARAMETER`, `NULL`).
//!   - For zero GUID, requires non-NULL `lpLocaleName` with `wcsnlen < 85`, applies the
//!     15-entry case-insensitive `s_nlsSortNameToIcuSortNameMapping` (`0x1b44d0`), and opens
//!     the ICU collator.
//!   - Populates `sorting_handle`: `+0x00 dwVersion = 2`, `+0xc8 guidCustomVersion`
//!     (`{idx, 0x160e, 0x4ab2, [0x96, 0xdd, 0x3e, 0x34, 0x2b, 0xa4, 0x03, 0x63]}` from
//!     `MapLocaleToGuid` `0x3f108`), `+0xd8 dwSortVersion = 0x01020000`, and 6 `VA_DISPATCH`-registered
//!     callback pointers at `+0xe0..+0x108`.
//! - `void WINAPI SortCloseHandle(PSORTING_HANDLE pSortHandle)`:
//!   - Safely destroys a live `sorting_handle` and its collators; NULL is a no-op.
//! - `int WINAPI SortGetSearchKey(PSORTING_HANDLE h, DWORD dwFlags, PCWCH lpSrcStr, int cchSrc, BYTE *lpDestStr, int cbDest)`:
//!   - Rejects NULL `lpSrcStr`, `cchSrc == 0`, `cbDest < 0`, `lpDestStr == NULL && cbDest != 0`,
//!     or `lpSrcStr == lpDestStr` with `ERROR_INVALID_PARAMETER` (`87`) and returns `-1`.
//!   - Only accepts `dwFlags == 0x10` (`LINGUISTIC_IGNORECASE`) or `0x30`
//!     (`LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC`); all other flags fail with
//!     `ERROR_INVALID_FLAGS` (`1004`) and return `-1`.
//!   - Generates the prefix search key via `GeneratePrefixSearchKey` (`0x3e4e4`) using
//!     `ucol_openElements` / `ucol_next` and `g_minimalPrimaryWeight` derived from `U+FFFE`
//!     (`0x3f210`). Returns required byte count on `cbDest == 0`; on `needed > cbDest`,
//!     writes `0u8` to `lpDestStr[0]`, sets `ERROR_INSUFFICIENT_BUFFER` (`122`), and returns `-1`.

use super::*;
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Constants & error mapping
// ---------------------------------------------------------------------------

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_OUTOFMEMORY: u32 = 14;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_ILLEGAL_CHARACTER: u32 = 582;
const ERROR_NOACCESS: u32 = 998;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_UNIDENTIFIED_ERROR: u32 = 1287;
const ERROR_INTERNAL_ERROR: u32 = 1359;
const ERROR_INVALID_INDEX: u32 = 1413;
const ERROR_FUNCTION_FAILED: u32 = 1627;

const LOCALE_NAME_MAX_LENGTH: usize = 85;
const MAX_LIVE_GROUPING_ARRAYS: usize = 4096;
const MAX_LIVE_SORT_HANDLES: usize = 512;
const MAX_CACHED_COLLATORS_PER_HANDLE: usize = 64;

// Win32 collation / NLS flags (exact bit masks from icu.dll 68.2.0.6)
const NORM_IGNORECASE: u32 = 0x0000_0001;
const NORM_IGNORENONSPACE: u32 = 0x0000_0002;
const NORM_IGNORESYMBOLS: u32 = 0x0000_0004;
const SORT_DIGITSASNUMBERS: u32 = 0x0000_0008;
const LINGUISTIC_IGNORECASE: u32 = 0x0000_0010;
const LINGUISTIC_IGNOREDIACRITIC: u32 = 0x0000_0020;
const SORT_STRINGSORT: u32 = 0x0000_1000;
const NORM_IGNOREKANATYPE: u32 = 0x0001_0000;
const NORM_IGNOREWIDTH: u32 = 0x0002_0000;
const COMPARE_STOP_AT_NUL_FLAG: u32 = 0x1000_0000;

const FIND_STARTSWITH: u32 = 0x0010_0000;
const FIND_ENDSWITH: u32 = 0x0020_0000;
const FIND_FROMSTART: u32 = 0x0040_0000;
const FIND_FROMEND: u32 = 0x0080_0000;
const FIND_DIRECTION_MASK: u32 = FIND_STARTSWITH | FIND_ENDSWITH | FIND_FROMSTART | FIND_FROMEND;

const LCMAP_LOWERCASE: u32 = 0x0000_0100;
const LCMAP_UPPERCASE: u32 = 0x0000_0200;
const LCMAP_TITLECASE: u32 = 0x0000_0300;
const LCMAP_LINGUISTIC_CASING: u32 = 0x0100_0000;
const COMPARE_STRING_FN: u32 = 1;

// ICU enum constants
const UCOL_ALTERNATE_HANDLING: i32 = 1;
const UCOL_CASE_LEVEL: i32 = 3;
const UCOL_STRENGTH: i32 = 5;
const UCOL_NUMERIC_COLLATION: i32 = 7;

const UCOL_DEFAULT: i32 = -1;
const UCOL_PRIMARY: i32 = 0;
const UCOL_SECONDARY: i32 = 1;
const UCOL_TERTIARY: i32 = 2;
const UCOL_IDENTICAL: i32 = 15;
const UCOL_ON: i32 = 17;
const UCOL_SHIFTED: i32 = 20;
const UCOL_REORDER_CODE_SPACE: i32 = 0x1000;
const UCOL_NULLORDER: i32 = -1;
const USEARCH_DONE: i32 = -1;

const ULOC_ACTUAL_LOCALE: i32 = 0;
const ULOCDATA_ES_STANDARD: i32 = 0;
const ULOCDATA_ES_INDEX: i32 = 2;

const ZERO_GUID: [u8; 16] = [0u8; 16];

// `c_baseIcuVersionGuid` at icu.dll RVA 0x1e9038:
// {00000000-160e-4ab2-96dd-3e342ba40363}
const BASE_ICU_VERSION_GUID: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x0e, 0x16, 0xb2, 0x4a, 0x96, 0xdd, 0x3e, 0x34, 0x2b, 0xa4, 0x03, 0x63,
];

// `c_icuCollationNameToGuidIncrementJumplist` at icu.dll RVA 0x24c470..0x24c7d8 (109 entries).
const ICU_COLLATION_GUID_JUMPLIST: [&str; 109] = [
    "root",
    "aa",
    "af",
    "am",
    "ar",
    "as",
    "az",
    "be",
    "bg",
    "bn",
    "br",
    "bs",
    "bs-Cyrl",
    "ceb",
    "chr",
    "cs",
    "cu",
    "cy",
    "da",
    "dsb",
    "ee",
    "el",
    "en-US-u-va-posix",
    "eo",
    "es",
    "et",
    "fa",
    "fa-AF",
    "ff-Adlm",
    "fi",
    "fil",
    "fo",
    "fr-CA",
    "gl",
    "gu",
    "ha",
    "haw",
    "he",
    "hi",
    "hr",
    "hsb",
    "hu",
    "hy",
    "ig",
    "is",
    "ja",
    "ka",
    "kk",
    "kl",
    "km",
    "kn",
    "ko",
    "kok",
    "ky",
    "lkt",
    "ln",
    "lo",
    "lt",
    "lv",
    "mk",
    "ml",
    "mn",
    "mr",
    "mt",
    "my",
    "nb",
    "ne",
    "nn",
    "nso",
    "om",
    "or",
    "pa",
    "pl",
    "ps",
    "ro",
    "ru",
    "se",
    "si",
    "sk",
    "sl",
    "smn",
    "sq",
    "sr",
    "sr-Latn",
    "ssy",
    "sv",
    "ta",
    "te",
    "th",
    "tk",
    "tn",
    "to",
    "tr",
    "ug",
    "uk",
    "ur",
    "uz",
    "vi",
    "vo",
    "wo",
    "yi",
    "yo",
    "zh",
    "zh-u-co-stroke",
    "de-u-co-phonebk",
    "es-u-co-trad",
    "ja-u-co-unihan",
    "zh-u-co-unihan",
    "zh-u-co-zhuyin",
];

// `s_nlsSortNameToIcuSortNameMapping` at icu.dll RVA 0x1b44d0..0x1b45c0 (15 entries).
const NLS_SORT_NAME_TO_ICU: [(&str, &str); 15] = [
    ("de-DE_phoneb", "de-DE-u-co-phonebk"),
    ("es-ES_tradnl", "es-ES-u-co-trad"),
    ("hu-HU_technl", "hu"),
    ("ja-JP_radstr", "ja-JP-u-co-unihan"),
    ("ka-GE_modern", "ka"),
    ("x-IV_mathan", "root"),
    ("zh-CN_phoneb", "zh-Hans-CN"),
    ("zh-CN_stroke", "zh-CN-u-co-stroke"),
    ("zh-HK_radstr", "zh-HK-u-co-unihan"),
    ("zh-MO_radstr", "zh-MO-u-co-unihan"),
    ("zh-MO_stroke", "zh-MO-u-co-stroke"),
    ("zh-SG_phoneb", "zh-Hans-SG"),
    ("zh-SG_stroke", "zh-SG-u-co-stroke"),
    ("zh-TW_pronun", "zh-TW-u-co-zhuyin"),
    ("zh-TW_radstr", "zh-TW-u-co-unihan"),
];

#[inline]
fn map_icu_error_to_win32(err: i32, default_err: u32) -> u32 {
    match err {
        0 => ERROR_SUCCESS,
        1 => ERROR_INVALID_PARAMETER,
        2 | 4 => ERROR_FILE_NOT_FOUND,
        3 | 13 | 14 | 17 => ERROR_INVALID_DATA,
        5 => ERROR_INTERNAL_ERROR,
        7 => ERROR_OUTOFMEMORY,
        8 => ERROR_INVALID_INDEX,
        10..=12 => ERROR_ILLEGAL_CHARACTER,
        15 => ERROR_BUFFER_OVERFLOW,
        30 => ERROR_NOACCESS,
        _ => default_err,
    }
}

#[inline]
fn hresult_from_win32(win32: u32) -> i32 {
    if win32 == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (win32 & 0xFFFF)) as i32
    }
}

// ---------------------------------------------------------------------------
// ABI structs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct IcuGroupingLetterEntry {
    reserved_flags: u32,
    pad_04: u32,
    letter: *mut u16,
    reserved_10: usize,
    reserved_18: usize,
}

const _: () = {
    assert!(std::mem::size_of::<IcuGroupingLetterEntry>() == 0x20);
    assert!(std::mem::offset_of!(IcuGroupingLetterEntry, letter) == 0x08);
};

#[repr(C)]
#[allow(dead_code)]
struct SortingHandle {
    dw_version: u32,
    pad_04: u32,
    reserved_08: usize,
    locale_name: [u16; LOCALE_NAME_MAX_LENGTH],
    pad_ba: [u8; 6],
    reserved_c0: usize,
    guid_custom_version: [u8; 16],
    dw_sort_version: u32,
    pad_dc: u32,
    pfn_sort_get_sort_key: usize,
    pfn_sort_change_case: usize,
    pfn_sort_compare_string: usize,
    pfn_sort_find_string: usize,
    pfn_sort_is_defined_string: usize,
    pfn_sort_get_hash_code: usize,
}

const _: () = {
    assert!(std::mem::offset_of!(SortingHandle, reserved_08) == 0x08);
    assert!(std::mem::offset_of!(SortingHandle, locale_name) == 0x10);
    assert!(std::mem::offset_of!(SortingHandle, reserved_c0) == 0xc0);
    assert!(std::mem::offset_of!(SortingHandle, guid_custom_version) == 0xc8);
    assert!(std::mem::offset_of!(SortingHandle, dw_sort_version) == 0xd8);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_get_sort_key) == 0xe0);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_change_case) == 0xe8);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_compare_string) == 0xf0);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_find_string) == 0xf8);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_is_defined_string) == 0x100);
    assert!(std::mem::offset_of!(SortingHandle, pfn_sort_get_hash_code) == 0x108);
};

// ---------------------------------------------------------------------------
// Host libicucore wrappers (RAII)
// ---------------------------------------------------------------------------

struct NativeCollator(*mut c_void);

impl Drop for NativeCollator {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(close) = icu_sym!("ucol_close", unsafe extern "C" fn(*mut c_void)) {
                unsafe { close(self.0) };
            }
        }
    }
}

struct NativeUSet(*mut c_void);

impl Drop for NativeUSet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(close) = icu_sym!("uset_close", unsafe extern "C" fn(*mut c_void)) {
                unsafe { close(self.0) };
            }
        }
    }
}

struct NativeLocData(*mut c_void);

impl Drop for NativeLocData {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(close) = icu_sym!("ulocdata_close", unsafe extern "C" fn(*mut c_void)) {
                unsafe { close(self.0) };
            }
        }
    }
}

struct NativeColElements(*mut c_void);

impl Drop for NativeColElements {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(close) = icu_sym!("ucol_closeElements", unsafe extern "C" fn(*mut c_void)) {
                unsafe { close(self.0) };
            }
        }
    }
}

struct NativeStringSearch(*mut c_void);

impl Drop for NativeStringSearch {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(close) = icu_sym!("usearch_close", unsafe extern "C" fn(*mut c_void)) {
                unsafe { close(self.0) };
            }
        }
    }
}

#[inline]
fn wide_ptr(units: &[u16]) -> *const u16 {
    if units.is_empty() {
        null()
    } else {
        units.as_ptr()
    }
}

unsafe fn open_native_collator(locale: &CStr) -> Result<NativeCollator, u32> {
    let open = icu_sym!(
        "ucol_open",
        unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
    )
    .ok_or(ERROR_INTERNAL_ERROR)?;
    let mut err = U_ZERO_ERROR;
    let raw = open(locale.as_ptr(), &mut err);
    if u_failure(err) {
        if !raw.is_null() {
            drop(NativeCollator(raw));
        }
        return Err(map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR));
    }
    if raw.is_null() {
        return Err(ERROR_INTERNAL_ERROR);
    }
    Ok(NativeCollator(raw))
}

unsafe fn clone_native_collator(base: *const c_void) -> Result<NativeCollator, u32> {
    let mut err = U_ZERO_ERROR;
    let raw = if let Some(clone) = icu_sym!(
        "ucol_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    ) {
        clone(base, &mut err)
    } else {
        let safe_clone = icu_sym!(
            "ucol_safeClone",
            unsafe extern "C" fn(*const c_void, *mut c_void, *mut i32, *mut i32) -> *mut c_void
        )
        .ok_or(ERROR_INTERNAL_ERROR)?;
        safe_clone(base, null_mut(), null_mut(), &mut err)
    };
    if u_failure(err) || raw.is_null() {
        if !raw.is_null() {
            drop(NativeCollator(raw));
        }
        return Err(if u_failure(err) {
            map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR)
        } else {
            ERROR_INTERNAL_ERROR
        });
    }
    Ok(NativeCollator(raw))
}

unsafe fn strcoll_native(col: *const c_void, a: &[u16], b: &[u16]) -> i32 {
    let Some(strcoll) = icu_sym!(
        "ucol_strcoll",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32
    ) else {
        return 0;
    };
    strcoll(col, wide_ptr(a), a.len() as i32, wide_ptr(b), b.len() as i32)
}

unsafe fn extract_uset_items(uset: *const c_void) -> Vec<Vec<u16>> {
    let Some(item_count) = icu_sym!("uset_getItemCount", unsafe extern "C" fn(*const c_void) -> i32)
    else {
        return Vec::new();
    };
    let Some(get_item) = icu_sym!(
        "uset_getItem",
        unsafe extern "C" fn(
            *const c_void,
            i32,
            *mut i32,
            *mut i32,
            *mut u16,
            i32,
            *mut i32,
        ) -> i32
    ) else {
        return Vec::new();
    };

    let count = item_count(uset);
    if count <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut buf = [0u16; 64];
    for idx in 0..count {
        let mut start = 0i32;
        let mut end = 0i32;
        let mut err = U_ZERO_ERROR;
        let len = get_item(
            uset,
            idx,
            &mut start,
            &mut end,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut err,
        );
        if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
            continue;
        }
        if len == 0 {
            if start <= end {
                for cp in start..=end {
                    let Some(ch) = char::from_u32(cp as u32) else {
                        continue;
                    };
                    let mut tmp = [0u16; 2];
                    out.push(ch.encode_utf16(&mut tmp).to_vec());
                }
            }
        } else if len > 0 {
            let need = len as usize;
            if need <= buf.len() {
                out.push(buf[..need].to_vec());
            } else {
                let mut wide = vec![0u16; need];
                let mut err2 = U_ZERO_ERROR;
                let len2 = get_item(
                    uset,
                    idx,
                    &mut start,
                    &mut end,
                    wide.as_mut_ptr(),
                    need as i32,
                    &mut err2,
                );
                if !u_failure(err2) && len2 > 0 {
                    wide.truncate(len2 as usize);
                    out.push(wide);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Real ICU AlphabeticIndex implementation (Grouping Letters)
// ---------------------------------------------------------------------------

struct AlphaBucket {
    label: Vec<u16>,
    lower_boundary: Vec<u16>,
}

struct AlphaIndex {
    collator: NativeCollator,
    buckets: Vec<AlphaBucket>,
}

impl AlphaIndex {
    unsafe fn build(locale: &CStr) -> Result<Self, i32> {
        let col = open_native_collator(locale).map_err(hresult_from_win32)?;
        let set_attr = icu_sym!(
            "ucol_setAttribute",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or_else(|| hresult_from_win32(ERROR_INTERNAL_ERROR))?;
        let mut err = U_ZERO_ERROR;
        set_attr(col.0, UCOL_STRENGTH, UCOL_PRIMARY, &mut err);
        if u_failure(err) {
            return Err(hresult_from_win32(map_icu_error_to_win32(
                err,
                ERROR_INTERNAL_ERROR,
            )));
        }

        // 1. Collect script-first (U+FDD1) and Chinese index (U+FDD0) contractions from the collator.
        let mut first_scripts: Vec<Vec<u16>> = Vec::new();
        let mut chinese_index: Vec<Vec<u16>> = Vec::new();
        if let (Some(open_set), Some(get_ce)) = (
            icu_sym!("uset_openEmpty", unsafe extern "C" fn() -> *mut c_void),
            icu_sym!(
                "ucol_getContractionsAndExpansions",
                unsafe extern "C" fn(*const c_void, *mut c_void, *mut c_void, i8, *mut i32)
            ),
        ) {
            let uset = NativeUSet(open_set());
            if !uset.0.is_null() {
                let mut ce_err = U_ZERO_ERROR;
                get_ce(col.0, uset.0, null_mut(), 1, &mut ce_err);
                if !u_failure(ce_err) {
                    for item in extract_uset_items(uset.0) {
                        if item.len() >= 2 && item[0] == 0xFDD1 {
                            if strcoll_native(col.0, &item, &[]) > 0 {
                                first_scripts.push(item);
                            }
                        } else if item.len() >= 2 && item[0] == 0xFDD0 {
                            if strcoll_native(col.0, &item, &[]) > 0 {
                                chinese_index.push(item);
                            }
                        }
                    }
                }
            }
        }
        first_scripts.sort_by(|a, b| strcoll_native(col.0, a, b).cmp(&0));
        first_scripts.dedup_by(|a, b| strcoll_native(col.0, a, b) == 0);

        // 2. Gather index labels: Chinese U+FDD0 contractions first, else CLDR ExemplarCharactersIndex
        //    falling back to standard exemplars uppercased when index exemplars are absent.
        let mut raw_labels: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
        if !chinese_index.is_empty() {
            chinese_index.sort_by(|a, b| strcoll_native(col.0, a, b).cmp(&0));
            for entry in chinese_index {
                let display = entry[1..].to_vec();
                raw_labels.push((display, entry));
            }
        } else if let (Some(ld_open), Some(ld_exemplar), Some(open_set)) = (
            icu_sym!(
                "ulocdata_open",
                unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
            ),
            icu_sym!(
                "ulocdata_getExemplarSet",
                unsafe extern "C" fn(*mut c_void, *mut c_void, u32, i32, *mut i32) -> *mut c_void
            ),
            icu_sym!("uset_openEmpty", unsafe extern "C" fn() -> *mut c_void),
        ) {
            let mut ld_err = U_ZERO_ERROR;
            let ld = NativeLocData(ld_open(locale.as_ptr(), &mut ld_err));
            if !ld.0.is_null() && !u_failure(ld_err) {
                let uset = NativeUSet(open_set());
                if !uset.0.is_null() {
                    let mut ex_err = U_ZERO_ERROR;
                    let res = ld_exemplar(ld.0, uset.0, 0, ULOCDATA_ES_INDEX, &mut ex_err);
                    if !u_failure(ex_err) && !res.is_null() {
                        for item in extract_uset_items(uset.0) {
                            if strcoll_native(col.0, &item, &[]) > 0 {
                                raw_labels.push((item.clone(), item));
                            }
                        }
                    } else if ex_err == U_MISSING_RESOURCE_ERROR {
                        let uset_std = NativeUSet(open_set());
                        if !uset_std.0.is_null() {
                            let mut std_err = U_ZERO_ERROR;
                            let res2 =
                                ld_exemplar(ld.0, uset_std.0, 0, ULOCDATA_ES_STANDARD, &mut std_err);
                            if !u_failure(std_err) && !res2.is_null() {
                                for item in extract_uset_items(uset_std.0) {
                                    if strcoll_native(col.0, &item, &[]) > 0 {
                                        let upper = to_upper_wide(&item, locale);
                                        raw_labels.push((upper, item));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Sort and primary-deduplicate normal buckets.
        raw_labels.sort_by(|a, b| strcoll_native(col.0, &a.1, &b.1).cmp(&0));
        let mut unique_labels: Vec<(Vec<u16>, Vec<u16>)> = Vec::with_capacity(raw_labels.len());
        for (disp, bound) in raw_labels {
            if let Some(last) = unique_labels.last() {
                if strcoll_native(col.0, &last.1, &bound) == 0 {
                    continue;
                }
            }
            unique_labels.push((disp, bound));
        }

        // 4. Construct underflow ("!"), normal (+ inflow "…" across script gaps), and overflow ("…").
        let underflow_label = vec!['!' as u16];
        let ellipsis_label = vec![0x2026u16];
        let mut buckets = Vec::with_capacity(unique_labels.len() + 2);
        buckets.push(AlphaBucket {
            label: underflow_label,
            lower_boundary: Vec::new(),
        });

        let script_of = |bound: &[u16]| -> Option<usize> {
            if first_scripts.is_empty() {
                return None;
            }
            let mut lo = 0usize;
            let mut hi = first_scripts.len();
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if strcoll_native(col.0, bound, &first_scripts[mid]) < 0 {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            lo.checked_sub(1)
        };

        let mut last_script: Option<usize> = None;
        for (disp, bound) in unique_labels {
            let cur_script = script_of(&bound);
            if let (Some(prev), Some(cur)) = (last_script, cur_script) {
                if cur > prev + 1 && prev + 1 < first_scripts.len() {
                    buckets.push(AlphaBucket {
                        label: ellipsis_label.clone(),
                        lower_boundary: first_scripts[prev + 1].clone(),
                    });
                }
            }
            buckets.push(AlphaBucket {
                label: disp,
                lower_boundary: bound,
            });
            if cur_script.is_some() {
                last_script = cur_script;
            }
        }

        let overflow_boundary = match last_script {
            Some(prev) if prev + 1 < first_scripts.len() => Some(first_scripts[prev + 1].clone()),
            None if buckets.len() == 1 => first_scripts.first().cloned(),
            _ => None,
        };
        if let Some(bound) = overflow_boundary {
            buckets.push(AlphaBucket {
                label: ellipsis_label,
                lower_boundary: bound,
            });
        } else if buckets.len() == 1 {
            buckets.push(AlphaBucket {
                label: ellipsis_label,
                lower_boundary: Vec::new(),
            });
        }

        Ok(Self {
            collator: col,
            buckets,
        })
    }

    unsafe fn bucket_index_for_unit(&self, unit: u16) -> usize {
        if self.buckets.len() <= 1 {
            return 0;
        }
        let probe = [unit];
        let mut lo = 0usize;
        let mut hi = self.buckets.len();
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            let bound = &self.buckets[mid].lower_boundary;
            if bound.is_empty() || strcoll_native(self.collator.0, &probe, bound) < 0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    }
}

unsafe fn to_upper_wide(src: &[u16], locale: &CStr) -> Vec<u16> {
    let Some(to_upper) = icu_sym!(
        "u_strToUpper",
        unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32
    ) else {
        return src.to_vec();
    };
    let mut out = vec![0u16; src.len().saturating_add(4)];
    let mut err = U_ZERO_ERROR;
    let needed = to_upper(
        out.as_mut_ptr(),
        out.len() as i32,
        wide_ptr(src),
        src.len() as i32,
        locale.as_ptr(),
        &mut err,
    );
    if err == U_BUFFER_OVERFLOW_ERROR && needed > 0 {
        out.resize(needed as usize, 0);
        err = U_ZERO_ERROR;
        let written = to_upper(
            out.as_mut_ptr(),
            out.len() as i32,
            wide_ptr(src),
            src.len() as i32,
            locale.as_ptr(),
            &mut err,
        );
        if !u_failure(err) && written >= 0 {
            out.truncate(written as usize);
            return out;
        }
    } else if !u_failure(err) && needed >= 0 {
        out.truncate(needed as usize);
        return out;
    }
    src.to_vec()
}

// ---------------------------------------------------------------------------
// Grouping letters ownership registry & helpers
// ---------------------------------------------------------------------------

struct GroupingArrayRecord {
    _entries: crate::heap::ProcessView,
    _labels: Vec<crate::heap::ProcessView>,
}

fn grouping_arrays() -> &'static Mutex<HashMap<usize, GroupingArrayRecord>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, GroupingArrayRecord>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

/// Exact match to `ConvertLocaleName<255>` (`icu.dll` RVA `0x4076c`).
unsafe fn convert_locale_name(locale_name: *const u16) -> Result<CString, i32> {
    if locale_name.is_null() {
        return Ok(CString::new("").unwrap());
    }
    let len = checked_terminated_len(locale_name, LOCALE_NAME_MAX_LENGTH).map_err(|_| E_INVALIDARG)?;
    if len == LOCALE_NAME_MAX_LENGTH {
        return Err(E_INVALIDARG);
    }
    let mut ascii = Vec::with_capacity(len);
    for i in 0..len {
        let u = locale_name.wrapping_add(i).read_unaligned();
        if u > 0x7f {
            return Err(E_INVALIDARG);
        }
        ascii.push(u as u8);
    }
    CString::new(ascii).map_err(|_| E_INVALIDARG)
}

unsafe fn alloc_cotask_wide_z(units: &[u16]) -> *mut u16 {
    let Some(bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return null_mut();
    };
    let mem = crate::misc::combase::malloc::alloc(bytes).cast::<u16>();
    if mem.is_null() {
        return null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        mem.wrapping_add(i).write_unaligned(u);
    }
    mem.wrapping_add(units.len()).write_unaligned(0);
    mem
}

// ---------------------------------------------------------------------------
// Exported Grouping Letter APIs (ordinals 1..=3)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CloseDefaultICUGroupingLetters(
    letters: *mut c_void,
    _count: i32,
) {
    if letters.is_null() {
        return;
    }
    let record = grouping_arrays()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(letters as usize));
    drop(record);
}

pub unsafe extern "win64" fn GetDefaultICUGroupingLetters(
    locale_name: *const u16,
    out_letters: *mut *mut c_void,
    out_count: *mut i32,
) -> i32 {
    if (out_letters as usize) < (out_count as usize).saturating_add(4)
        && (out_count as usize) < (out_letters as usize).saturating_add(8)
    {
        return E_INVALIDARG;
    }
    if !text_span(out_letters, 1, true) || !text_span(out_count, 1, true) {
        if text_span(out_letters, 1, true) {
            out_letters.write_unaligned(null_mut());
        }
        if text_span(out_count, 1, true) {
            out_count.write_unaligned(0);
        }
        return E_INVALIDARG;
    }
    out_letters.write_unaligned(null_mut());
    out_count.write_unaligned(0);

    let locale_cstr = match convert_locale_name(locale_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let index = match AlphaIndex::build(&locale_cstr) {
        Ok(idx) => idx,
        Err(hr) => return hr,
    };

    let count = index.buckets.len();
    {
        let reg = grouping_arrays().lock().unwrap_or_else(|e| e.into_inner());
        if reg.len() >= MAX_LIVE_GROUPING_ARRAYS {
            return E_OUTOFMEMORY;
        }
    }

    let Some(array_bytes) = count.checked_mul(std::mem::size_of::<IcuGroupingLetterEntry>()) else {
        return E_OUTOFMEMORY;
    };
    let Some(entries) = crate::heap::ProcessView::new(array_bytes.max(1)) else {
        return E_OUTOFMEMORY;
    };
    let array_mem = entries.as_ptr();

    let mut labels = Vec::with_capacity(count);
    for (i, bucket) in index.buckets.iter().enumerate() {
        let Some(label) = crate::heap::ProcessView::wide(&bucket.label) else {
            return E_OUTOFMEMORY;
        };
        let s = label.as_ptr().cast();
        labels.push(label);
        let entry = IcuGroupingLetterEntry {
            reserved_flags: 0,
            pad_04: 0,
            letter: s,
            reserved_10: 0,
            reserved_18: 0,
        };
        array_mem
            .cast::<IcuGroupingLetterEntry>()
            .wrapping_add(i)
            .write_unaligned(entry);
    }

    {
        let mut reg = grouping_arrays().lock().unwrap_or_else(|e| e.into_inner());
        if reg.len() >= MAX_LIVE_GROUPING_ARRAYS {
            return E_OUTOFMEMORY;
        }
        reg.insert(array_mem as usize, GroupingArrayRecord { _entries: entries, _labels: labels });
    }

    out_letters.write_unaligned(array_mem);
    out_count.write_unaligned(count as i32);
    S_OK
}

pub unsafe extern "win64" fn GetICUGroupingLetter(
    locale_name: *const u16,
    input: *const u16,
    out_label1: *mut *mut u16,
    out_label2: *mut *mut u16,
) -> i32 {
    if (!out_label1.is_null() && !text_span(out_label1, 1, true))
        || (!out_label2.is_null() && !text_span(out_label2, 1, true))
        || (!out_label1.is_null() && !out_label2.is_null()
            && (out_label1 as usize).abs_diff(out_label2 as usize) < 8)
    {
        return E_INVALIDARG;
    }
    if !out_label1.is_null() {
        out_label1.write_unaligned(null_mut());
    }
    if !out_label2.is_null() {
        out_label2.write_unaligned(null_mut());
    }

    let locale_cstr = match convert_locale_name(locale_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    if !text_span(input, 1, false) {
        return E_INVALIDARG;
    }

    let index = match AlphaIndex::build(&locale_cstr) {
        Ok(idx) => idx,
        Err(hr) => return hr,
    };

    let first_unit = input.read_unaligned();
    let bucket_idx = index.bucket_index_for_unit(first_unit);
    let label = &index.buckets[bucket_idx].label;

    let mut alloc1: *mut u16 = null_mut();
    if !out_label1.is_null() {
        alloc1 = alloc_cotask_wide_z(label);
        if alloc1.is_null() {
            return E_OUTOFMEMORY;
        }
        out_label1.write_unaligned(alloc1);
    }

    if !out_label2.is_null() {
        let alloc2 = alloc_cotask_wide_z(label);
        if alloc2.is_null() {
            if !out_label1.is_null() && !alloc1.is_null() {
                crate::misc::combase::malloc::free(alloc1.cast());
                out_label1.write_unaligned(null_mut());
            }
            return E_OUTOFMEMORY;
        }
        out_label2.write_unaligned(alloc2);
    }

    S_OK
}

// ---------------------------------------------------------------------------
// IcuSortingAdapter helpers, state, and redirect callbacks
// ---------------------------------------------------------------------------

/// Exact match to `IcuSortingAdapter::AreCollationFlagsValid` (`0x3e1e4`).
#[inline]
fn are_collation_flags_valid(flags: u32) -> bool {
    if (flags & 0xb7fc_efc0) != 0 {
        return false;
    }
    if (flags & (NORM_IGNORENONSPACE | LINGUISTIC_IGNOREDIACRITIC))
        == (NORM_IGNORENONSPACE | LINGUISTIC_IGNOREDIACRITIC)
    {
        return false;
    }
    if (flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE))
        == (NORM_IGNORECASE | LINGUISTIC_IGNORECASE)
    {
        return false;
    }
    true
}

/// Exact match to `IcuSortingAdapter::GetMaxStrength` (`0x3ee2c`).
#[inline]
fn get_max_strength(cur: i32, cand: i32) -> Result<i32, u32> {
    if !(UCOL_DEFAULT..=16).contains(&cur) || !(UCOL_DEFAULT..=16).contains(&cand) {
        return Err(ERROR_INTERNAL_ERROR);
    }
    Ok(if cur == UCOL_DEFAULT {
        cand
    } else {
        cur.min(cand)
    })
}

/// Exact match to `IcuSortingAdapter::MapLocaleToGuid` (`0x3f108`).
fn map_locale_to_guid(bcp47_tag: &str) -> [u8; 16] {
    let lookup = if bcp47_tag.is_empty() || bcp47_tag.eq_ignore_ascii_case("und") {
        "root"
    } else {
        bcp47_tag
    };
    if let Some(idx) = ICU_COLLATION_GUID_JUMPLIST
        .iter()
        .position(|entry| entry.eq_ignore_ascii_case(lookup))
    {
        let mut guid = BASE_ICU_VERSION_GUID;
        guid[0..4].copy_from_slice(&(idx as u32).to_le_bytes());
        guid
    } else {
        ZERO_GUID
    }
}

/// Exact match to `IcuSortingAdapter::GetCollatorForFlags` (`0x3eb7c`).
unsafe fn build_collator_for_flags(base: *const c_void, flags: u32) -> Result<NativeCollator, u32> {
    if !are_collation_flags_valid(flags) {
        return Err(ERROR_INVALID_FLAGS);
    }
    let col = clone_native_collator(base)?;
    let set_attr = icu_sym!(
        "ucol_setAttribute",
        unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
    )
    .ok_or(ERROR_INTERNAL_ERROR)?;
    let set_max_var = icu_sym!(
        "ucol_setMaxVariable",
        unsafe extern "C" fn(*mut c_void, i32, *mut i32)
    )
    .ok_or(ERROR_INTERNAL_ERROR)?;

    let mut err = U_ZERO_ERROR;
    let mut strength = UCOL_DEFAULT;
    let mut case_level = false;
    let mut set_max_var_space = true;
    let mut alternate_shifted = (flags & SORT_STRINGSORT) == 0;

    if (flags & SORT_DIGITSASNUMBERS) != 0 {
        set_attr(col.0, UCOL_NUMERIC_COLLATION, UCOL_ON, &mut err);
    }
    if (flags & NORM_IGNORENONSPACE) != 0 {
        strength = UCOL_PRIMARY;
        case_level = true;
    }
    if (flags & LINGUISTIC_IGNOREDIACRITIC) != 0 {
        strength = UCOL_PRIMARY;
        case_level = true;
    }
    if (flags & NORM_IGNORESYMBOLS) != 0 {
        strength = UCOL_TERTIARY;
        alternate_shifted = true;
        set_max_var_space = false;
    }

    strength = get_max_strength(
        strength,
        if (flags & NORM_IGNOREWIDTH) != 0 {
            UCOL_SECONDARY
        } else {
            UCOL_IDENTICAL
        },
    )?;
    strength = get_max_strength(
        strength,
        if (flags & NORM_IGNOREKANATYPE) != 0 {
            UCOL_SECONDARY
        } else {
            UCOL_IDENTICAL
        },
    )?;

    if (flags & LINGUISTIC_IGNORECASE) != 0 {
        strength = get_max_strength(strength, UCOL_SECONDARY)?;
        case_level = false;
    }
    if (flags & NORM_IGNORECASE) != 0 {
        strength = get_max_strength(strength, UCOL_SECONDARY)?;
    } else if case_level {
        set_attr(col.0, UCOL_CASE_LEVEL, UCOL_ON, &mut err);
    }

    if alternate_shifted {
        set_attr(col.0, UCOL_ALTERNATE_HANDLING, UCOL_SHIFTED, &mut err);
    }
    if set_max_var_space {
        set_max_var(col.0, UCOL_REORDER_CODE_SPACE, &mut err);
    }
    if strength != UCOL_DEFAULT {
        if !(0..=16).contains(&strength) {
            return Err(ERROR_INTERNAL_ERROR);
        }
        set_attr(col.0, UCOL_STRENGTH, strength, &mut err);
    }
    if u_failure(err) {
        return Err(map_icu_error_to_win32(err, ERROR_UNIDENTIFIED_ERROR));
    }
    Ok(col)
}

/// Exact match to `MinPrimaryWeightInitOnceFunction` (`0x3f210`).
unsafe fn minimal_primary_weight(col: *const c_void) -> Option<u8> {
    static MIN_WEIGHT: AtomicU8 = AtomicU8::new(0);
    let cached = MIN_WEIGHT.load(Ordering::Acquire);
    if cached != 0 {
        return Some(cached);
    }
    let open_elems = icu_sym!(
        "ucol_openElements",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> *mut c_void
    )?;
    let next_elem = icu_sym!(
        "ucol_next",
        unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
    )?;
    let probe = [0xFFFEu16];
    let mut err = U_ZERO_ERROR;
    let elems = NativeColElements(open_elems(col, probe.as_ptr(), 1, &mut err));
    if u_failure(err) || elems.0.is_null() {
        return None;
    }
    let ce = next_elem(elems.0, &mut err);
    if u_failure(err) || ce == UCOL_NULLORDER || ce == 0 {
        return None;
    }
    let primary = ((ce as u32) >> 16) as u16;
    let hi = (primary >> 8) as u8;
    let lo = (primary & 0xff) as u8;
    if primary == 0 || lo != 0 || hi == 0 || hi == 1 {
        return None;
    }
    MIN_WEIGHT.store(hi, Ordering::Release);
    Some(hi)
}

/// Exact match to `GeneratePrefixSearchKey` (`0x3e4e4`).
unsafe fn generate_prefix_search_key(
    include_secondary: bool,
    col: *const c_void,
    units: &[u16],
) -> Result<Vec<u8>, i32> {
    if units.is_empty() || units[0] == 0 {
        return Ok(Vec::new());
    }
    let open_elems = icu_sym!(
        "ucol_openElements",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> *mut c_void
    )
    .ok_or(U_INTERNAL_PROGRAM_ERROR)?;
    let next_elem = icu_sym!(
        "ucol_next",
        unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
    )
    .ok_or(U_INTERNAL_PROGRAM_ERROR)?;

    let mut err = U_ZERO_ERROR;
    let elems = NativeColElements(open_elems(col, units.as_ptr(), units.len() as i32, &mut err));
    if u_failure(err) || elems.0.is_null() {
        return Err(if u_failure(err) {
            err
        } else {
            U_INTERNAL_PROGRAM_ERROR
        });
    }

    let mut out: Vec<u8> = Vec::with_capacity(units.len().saturating_mul(2));
    if !include_secondary {
        loop {
            let ce = next_elem(elems.0, &mut err);
            if u_failure(err) {
                return Err(err);
            }
            if ce == UCOL_NULLORDER {
                break;
            }
            if ce == 0 {
                continue;
            }
            let primary = ((ce as u32) >> 16) as u16;
            if primary == 0 {
                continue;
            }
            out.push((primary >> 8) as u8);
            let lo = (primary & 0xff) as u8;
            if lo != 0 {
                out.push(lo);
            }
        }
        return Ok(out);
    }

    let min_weight = minimal_primary_weight(col).ok_or(U_INTERNAL_PROGRAM_ERROR)?;
    let mut first_ce = true;
    let mut prev_ce_bytes = 0usize;

    loop {
        let ce = next_elem(elems.0, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        if ce == UCOL_NULLORDER {
            break;
        }
        if ce == 0 {
            continue;
        }
        let primary = ((ce as u32) >> 16) as u16;
        let p_hi = (primary >> 8) as u8;
        let p_lo = (primary & 0xff) as u8;
        let secondary = (((ce as u32) >> 8) & 0xff) as u8;

        if first_ce || primary != 0 {
            first_ce = false;
            prev_ce_bytes = 0;
            if primary != 0 {
                out.push(p_hi);
                prev_ce_bytes = 1;
                if p_lo != 0 {
                    out.push(p_lo);
                    prev_ce_bytes = 2;
                }
            }
            out.push(secondary);
            prev_ce_bytes += 1;
        } else {
            // Secondary-only combining CE: insert `min_weight` immediately before
            // the trailing `prev_ce_bytes` bytes of the preceding CE, then append `secondary`.
            let split = out.len().saturating_sub(prev_ce_bytes);
            out.insert(split, min_weight);
            out.push(secondary);
            prev_ce_bytes = 1;
        }
    }

    Ok(out)
}

struct SortHandleState {
    _guest: crate::heap::ProcessView,
    locale_cstr: CString,
    base_collator: NativeCollator,
    cached_collators: HashMap<u32, NativeCollator>,
}

// SAFETY: Every `NativeCollator` is owned exclusively by this `SortHandleState`
// and accessed only while the per-handle `Mutex<SortHandleState>` is locked.
unsafe impl Send for SortHandleState {}

impl SortHandleState {
    unsafe fn collator_for_flags(&mut self, flags: u32) -> Result<*const c_void, u32> {
        if !are_collation_flags_valid(flags) {
            return Err(ERROR_INVALID_FLAGS);
        }
        if let Some(col) = self.cached_collators.get(&flags) {
            return Ok(col.0.cast_const());
        }
        let col = build_collator_for_flags(self.base_collator.0.cast_const(), flags)?;
        let raw = col.0.cast_const();
        if self.cached_collators.len() < MAX_CACHED_COLLATORS_PER_HANDLE {
            self.cached_collators.insert(flags, col);
            Ok(raw)
        } else {
            // Bounded cache full: evict oldest arbitrary entry to stay within cap.
            if let Some(&evict_key) = self.cached_collators.keys().next() {
                self.cached_collators.remove(&evict_key);
            }
            self.cached_collators.insert(flags, col);
            Ok(raw)
        }
    }
}

fn sort_handles() -> &'static Mutex<HashMap<usize, Arc<Mutex<SortHandleState>>>> {
    static HANDLES: OnceLock<Mutex<HashMap<usize, Arc<Mutex<SortHandleState>>>>> = OnceLock::new();
    HANDLES.get_or_init(Mutex::default)
}

fn pin_sort_handle(handle: *mut c_void) -> Option<Arc<Mutex<SortHandleState>>> {
    if handle.is_null() {
        return None;
    }
    sort_handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
}

#[inline]
fn register_redirect_va(ptr: usize) -> usize {
    if ptr != 0 {
        crate::register_native_va(ptr as u64, ptr);
    }
    ptr
}

unsafe fn read_sort_wide(src: *const u16, cch: i32) -> Result<Vec<u16>, u32> {
    if cch < 0 {
        checked_wide_input(src, -1).map_err(|_| ERROR_INVALID_PARAMETER)
    } else {
        checked_wide_input(src, cch).map_err(|_| ERROR_INVALID_PARAMETER)
    }
}

// ---------------------------------------------------------------------------
// 6 `sorting_handle` redirect callbacks (`+0xe0`..`+0x108`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sort_get_sort_key_redirect(
    handle: *mut c_void,
    flags: u32,
    src: *const u16,
    cch_src: i32,
    dst: *mut u8,
    cb_dst: i32,
    _reserved: *mut c_void,
    _lparam: isize,
) -> i32 {
    if src.is_null()
        || cch_src == 0
        || cb_dst < 0
        || (dst.is_null() && cb_dst > 0)
        || (src as usize == dst as usize)
        || (cb_dst > 0 && !text_span(dst, cb_dst as usize, true))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let Some(get_sort_key) = icu_sym!(
        "ucol_getSortKey",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32
    ) else {
        crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
        return 0;
    };

    let mut state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let col = match state.collator_for_flags(flags) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };

    let needed = get_sort_key(col, wide_ptr(&units), units.len() as i32, null_mut(), 0);
    if needed <= 0 {
        return needed.max(0);
    }
    if cb_dst == 0 {
        return needed;
    }
    if needed > cb_dst {
        dst.write_unaligned(0);
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let mut tmp = vec![0u8; needed as usize];
    let written = get_sort_key(
        col,
        wide_ptr(&units),
        units.len() as i32,
        tmp.as_mut_ptr(),
        needed,
    );
    let copy_len = (written.max(0) as usize).min(cb_dst as usize);
    for (i, &b) in tmp[..copy_len].iter().enumerate() {
        dst.wrapping_add(i).write_unaligned(b);
    }
    written
}

unsafe extern "win64" fn sort_change_case_redirect(
    handle: *mut c_void,
    flags: u32,
    src: *const u16,
    cch_src: i32,
    dst: *mut u16,
    cch_dst: i32,
    _reserved: *mut c_void,
    _lparam: isize,
) -> i32 {
    if src.is_null()
        || cch_src == 0
        || cch_dst < 0
        || (dst.is_null() && cch_dst > 0)
        || (cch_dst > 0 && !text_span(dst, cch_dst as usize, true))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mode = flags & !LCMAP_LINGUISTIC_CASING;
    if mode != LCMAP_LOWERCASE && mode != LCMAP_UPPERCASE && mode != LCMAP_TITLECASE {
        crate::teb::set_last_error(ERROR_INVALID_FLAGS);
        return 0;
    }
    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let include_nul = cch_src < 0;

    let state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let locale_ptr = state.locale_cstr.as_ptr();
    let mut err = U_ZERO_ERROR;
    let mut out = vec![0u16; units.len().saturating_add(4)];

    let needed = match mode {
        LCMAP_LOWERCASE => {
            let Some(f) = icu_sym!(
                "u_strToLower",
                unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32
            ) else {
                crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
                return 0;
            };
            let n = f(
                out.as_mut_ptr(),
                out.len() as i32,
                wide_ptr(&units),
                units.len() as i32,
                locale_ptr,
                &mut err,
            );
            if err == U_BUFFER_OVERFLOW_ERROR && n > 0 {
                out.resize(n as usize, 0);
                err = U_ZERO_ERROR;
                f(
                    out.as_mut_ptr(),
                    out.len() as i32,
                    wide_ptr(&units),
                    units.len() as i32,
                    locale_ptr,
                    &mut err,
                )
            } else {
                n
            }
        }
        LCMAP_UPPERCASE => {
            let Some(f) = icu_sym!(
                "u_strToUpper",
                unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32
            ) else {
                crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
                return 0;
            };
            let n = f(
                out.as_mut_ptr(),
                out.len() as i32,
                wide_ptr(&units),
                units.len() as i32,
                locale_ptr,
                &mut err,
            );
            if err == U_BUFFER_OVERFLOW_ERROR && n > 0 {
                out.resize(n as usize, 0);
                err = U_ZERO_ERROR;
                f(
                    out.as_mut_ptr(),
                    out.len() as i32,
                    wide_ptr(&units),
                    units.len() as i32,
                    locale_ptr,
                    &mut err,
                )
            } else {
                n
            }
        }
        _ => {
            let Some(f) = icu_sym!(
                "u_strToTitle",
                unsafe extern "C" fn(
                    *mut u16,
                    i32,
                    *const u16,
                    i32,
                    *mut c_void,
                    *const c_char,
                    *mut i32,
                ) -> i32
            ) else {
                crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
                return 0;
            };
            let n = f(
                out.as_mut_ptr(),
                out.len() as i32,
                wide_ptr(&units),
                units.len() as i32,
                null_mut(),
                locale_ptr,
                &mut err,
            );
            if err == U_BUFFER_OVERFLOW_ERROR && n > 0 {
                out.resize(n as usize, 0);
                err = U_ZERO_ERROR;
                f(
                    out.as_mut_ptr(),
                    out.len() as i32,
                    wide_ptr(&units),
                    units.len() as i32,
                    null_mut(),
                    locale_ptr,
                    &mut err,
                )
            } else {
                n
            }
        }
    };

    if u_failure(err) || needed < 0 {
        crate::teb::set_last_error(map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR));
        return 0;
    }
    out.truncate(needed as usize);
    if include_nul {
        out.push(0);
    }
    let total = out.len() as i32;
    if cch_dst == 0 {
        return total;
    }
    if total > cch_dst {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    for (i, &u) in out.iter().enumerate() {
        dst.wrapping_add(i).write_unaligned(u);
    }
    total
}

unsafe extern "win64" fn sort_compare_string_redirect(
    handle: *mut c_void,
    flags: u32,
    s1: *const u16,
    cch1: i32,
    s2: *const u16,
    cch2: i32,
    _reserved: *mut c_void,
    _lparam: isize,
) -> i32 {
    if s1.is_null() || s2.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let stop_at_nul = (flags & COMPARE_STOP_AT_NUL_FLAG) != 0;
    let col_flags = flags & !COMPARE_STOP_AT_NUL_FLAG;

    let mut v1 = match read_sort_wide(s1, cch1) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let mut v2 = match read_sort_wide(s2, cch2) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    if stop_at_nul {
        if let Some(pos) = v1.iter().position(|&u| u == 0) {
            v1.truncate(pos);
        }
        if let Some(pos) = v2.iter().position(|&u| u == 0) {
            v2.truncate(pos);
        }
    }

    let mut state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let col = match state.collator_for_flags(col_flags) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let cmp = strcoll_native(col, &v1, &v2);
    cmp + 2
}

unsafe extern "win64" fn sort_find_string_redirect(
    handle: *mut c_void,
    flags: u32,
    src: *const u16,
    cch_src: i32,
    pat: *const u16,
    cch_pat: i32,
    pcch_found: *mut i32,
    _reserved: *mut c_void,
    _lparam: isize,
) -> i32 {
    if src.is_null()
        || pat.is_null()
        || cch_src == 0
        || cch_pat == 0
        || (!pcch_found.is_null() && !text_span(pcch_found, 1, true))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    }
    let dir_flags = flags & FIND_DIRECTION_MASK;
    if dir_flags.count_ones() != 1 {
        crate::teb::set_last_error(ERROR_INVALID_FLAGS);
        return -1;
    }
    let col_flags = flags & !FIND_DIRECTION_MASK;
    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    };

    let src_units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return -1;
        }
    };
    let pat_units = match read_sort_wide(pat, cch_pat) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return -1;
        }
    };
    if pat_units.is_empty() {
        if !pcch_found.is_null() {
            pcch_found.write_unaligned(0);
        }
        return if (dir_flags & (FIND_FROMEND | FIND_ENDSWITH)) != 0 {
            src_units.len() as i32
        } else {
            0
        };
    }

    let (Some(open_search), Some(first), Some(last), Some(matched_len_fn)) = (
        icu_sym!(
            "usearch_openFromCollator",
            unsafe extern "C" fn(
                *const u16,
                i32,
                *const u16,
                i32,
                *const c_void,
                *mut c_void,
                *mut i32,
            ) -> *mut c_void
        ),
        icu_sym!(
            "usearch_first",
            unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
        ),
        icu_sym!(
            "usearch_last",
            unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
        ),
        icu_sym!(
            "usearch_getMatchedLength",
            unsafe extern "C" fn(*const c_void) -> i32
        ),
    ) else {
        crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
        return -1;
    };

    let mut state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let col = match state.collator_for_flags(col_flags) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return -1;
        }
    };

    let mut err = U_ZERO_ERROR;
    let search = NativeStringSearch(open_search(
        wide_ptr(&pat_units),
        pat_units.len() as i32,
        wide_ptr(&src_units),
        src_units.len() as i32,
        col,
        null_mut(),
        &mut err,
    ));
    if u_failure(err) || search.0.is_null() {
        crate::teb::set_last_error(map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR));
        return -1;
    }

    let pos = if (dir_flags & (FIND_FROMEND | FIND_ENDSWITH)) != 0 {
        last(search.0, &mut err)
    } else {
        first(search.0, &mut err)
    };
    if u_failure(err) {
        crate::teb::set_last_error(map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR));
        return -1;
    }
    if pos == USEARCH_DONE {
        crate::teb::set_last_error(ERROR_SUCCESS);
        return -1;
    }
    let mlen = matched_len_fn(search.0);
    if (dir_flags & FIND_STARTSWITH) != 0 && pos != 0 {
        crate::teb::set_last_error(ERROR_SUCCESS);
        return -1;
    }
    if (dir_flags & FIND_ENDSWITH) != 0 && pos + mlen != src_units.len() as i32 {
        crate::teb::set_last_error(ERROR_SUCCESS);
        return -1;
    }
    if !pcch_found.is_null() {
        pcch_found.write_unaligned(mlen);
    }
    pos
}

unsafe extern "win64" fn sort_is_defined_string_redirect(
    handle: *mut c_void,
    function: u32,
    flags: u32,
    src: *const u16,
    cch_src: i32,
) -> i32 {
    if pin_sort_handle(handle).is_none() || src.is_null() || cch_src == 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if function != COMPARE_STRING_FN || flags != 0 {
        crate::teb::set_last_error(ERROR_INVALID_FLAGS);
        return 0;
    }
    let units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let Some(is_defined) = icu_sym!("u_isdefined", unsafe extern "C" fn(i32) -> i8) else {
        crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
        return 0;
    };
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        let cp = if (0xD800..=0xDBFF).contains(&u) {
            if i + 1 >= units.len() {
                return 0;
            }
            let trail = units[i + 1];
            if !(0xDC00..=0xDFFF).contains(&trail) {
                return 0;
            }
            i += 2;
            0x10000 + (((u as i32 - 0xD800) << 10) | (trail as i32 - 0xDC00))
        } else if (0xDC00..=0xDFFF).contains(&u) {
            return 0;
        } else {
            i += 1;
            u as i32
        };
        if is_defined(cp) == 0 {
            return 0;
        }
    }
    1
}

unsafe extern "win64" fn sort_get_hash_code_redirect(
    handle: *mut c_void,
    flags: u32,
    src: *const u16,
    cch_src: i32,
    out_hash: *mut i32,
) -> i32 {
    if !text_span(out_hash, 1, true) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    out_hash.write_unaligned(0);
    if src.is_null() || cch_src == 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let (Some(get_sort_key), Some(key_hash)) = (
        icu_sym!(
            "ucol_getSortKey",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32
        ),
        icu_sym!(
            "ucol_keyHashCode",
            unsafe extern "C" fn(*const u8, i32) -> i32
        ),
    ) else {
        crate::teb::set_last_error(ERROR_FUNCTION_FAILED);
        return 0;
    };
    let mut state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let col = match state.collator_for_flags(flags) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return 0;
        }
    };
    let needed = get_sort_key(col, wide_ptr(&units), units.len() as i32, null_mut(), 0);
    if needed <= 0 {
        crate::teb::set_last_error(ERROR_FUNCTION_FAILED);
        return 0;
    }
    let mut key = vec![0u8; needed as usize];
    let written = get_sort_key(
        col,
        wide_ptr(&units),
        units.len() as i32,
        key.as_mut_ptr(),
        needed,
    );
    if written <= 0 {
        crate::teb::set_last_error(ERROR_FUNCTION_FAILED);
        return 0;
    }
    let hash = key_hash(key.as_ptr(), written);
    out_hash.write_unaligned(hash);
    hash
}

// ---------------------------------------------------------------------------
// Exported Sorting Adapter APIs (ordinals 4..=6)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SortCloseHandle(handle: *mut c_void) {
    if handle.is_null() {
        return;
    }
    let removed = sort_handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize));
    drop(removed);
}

pub unsafe extern "win64" fn SortGetHandle(
    locale_name: *const u16,
    version_info: *const c_void,
    reserved: u32,
) -> *mut c_void {
    if reserved != 0 {
        crate::teb::set_last_error(ERROR_INVALID_FLAGS);
        return null_mut();
    }

    let mut requested_guid = ZERO_GUID;
    if !version_info.is_null() {
        if !text_span(version_info.cast::<u32>(), 1, false) {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let info_size = version_info.cast::<u32>().read_unaligned();
        if info_size >= 0x20 {
            if !text_span(version_info.cast::<u8>(), 0x20, false) {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
            let guid_ptr = version_info.cast::<u8>().wrapping_add(0x10);
            for (i, b) in requested_guid.iter_mut().enumerate() {
                *b = guid_ptr.wrapping_add(i).read_unaligned();
            }
        }
    }

    let resolved_locale: CString = if requested_guid != ZERO_GUID {
        let idx = u32::from_le_bytes([
            requested_guid[0],
            requested_guid[1],
            requested_guid[2],
            requested_guid[3],
        ]) as usize;
        let Some(&mapped) = ICU_COLLATION_GUID_JUMPLIST.get(idx) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        CString::new(mapped).unwrap()
    } else {
        if locale_name.is_null() {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let len = match checked_terminated_len(locale_name, LOCALE_NAME_MAX_LENGTH) {
            Ok(n) if n < LOCALE_NAME_MAX_LENGTH => n,
            _ => {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
        };
        let mut ascii = Vec::with_capacity(len);
        for i in 0..len {
            let u = locale_name.wrapping_add(i).read_unaligned();
            if u > 0x7f {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
            ascii.push(u as u8);
        }
        let input_str = String::from_utf8(ascii).unwrap_or_default();
        let mapped = NLS_SORT_NAME_TO_ICU
            .iter()
            .find(|(nls, _)| nls.eq_ignore_ascii_case(&input_str))
            .map(|(_, icu_name)| *icu_name)
            .unwrap_or(input_str.as_str());
        if mapped.len() >= LOCALE_NAME_MAX_LENGTH + 1 {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        match CString::new(mapped) {
            Ok(c) => c,
            Err(_) => {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
        }
    };

    let base_collator = match open_native_collator(&resolved_locale) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return null_mut();
        }
    };

    // Derive actual BCP-47 tag and custom version GUID (`IcuSortingAdapter::Initialize` 0x3ef21..0x3efc7).
    let actual_guid = {
        let Some(get_loc) = icu_sym!(
            "ucol_getLocaleByType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char
        ) else {
            crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
            return null_mut();
        };
        let Some(to_tag) = icu_sym!(
            "uloc_toLanguageTag",
            unsafe extern "C" fn(*const c_char, *mut c_char, i32, i8, *mut i32) -> i32
        ) else {
            crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
            return null_mut();
        };
        let mut err = U_ZERO_ERROR;
        let actual_ptr = get_loc(base_collator.0, ULOC_ACTUAL_LOCALE, &mut err);
        if u_failure(err) || actual_ptr.is_null() {
            crate::teb::set_last_error(map_icu_error_to_win32(err, ERROR_INTERNAL_ERROR));
            return null_mut();
        }
        let mut tag_buf = [0u8; LOCALE_NAME_MAX_LENGTH];
        let mut tag_err = U_ZERO_ERROR;
        let tag_len = to_tag(
            actual_ptr,
            tag_buf.as_mut_ptr().cast(),
            LOCALE_NAME_MAX_LENGTH as i32,
            1,
            &mut tag_err,
        );
        if tag_err == U_STRING_NOT_TERMINATED_WARNING {
            tag_err = U_BUFFER_OVERFLOW_ERROR;
        }
        if u_failure(tag_err) || tag_len < 0 {
            crate::teb::set_last_error(map_icu_error_to_win32(tag_err, ERROR_INTERNAL_ERROR));
            return null_mut();
        }
        let used = (tag_len as usize).min(LOCALE_NAME_MAX_LENGTH - 1);
        let tag_str = std::str::from_utf8(&tag_buf[..used]).unwrap_or("");
        map_locale_to_guid(tag_str)
    };

    {
        let handles = sort_handles().lock().unwrap_or_else(|e| e.into_inner());
        if handles.len() >= MAX_LIVE_SORT_HANDLES {
            crate::teb::set_last_error(ERROR_OUTOFMEMORY);
            return null_mut();
        }
    }

    let Some(view) = crate::heap::ProcessView::new(std::mem::size_of::<SortingHandle>()) else {
        crate::teb::set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    };
    let guest_mem = view.as_ptr();

    let handle_struct = SortingHandle {
        dw_version: 2,
        pad_04: 0,
        reserved_08: 0,
        locale_name: [0u16; LOCALE_NAME_MAX_LENGTH],
        pad_ba: [0u8; 6],
        reserved_c0: 0,
        guid_custom_version: actual_guid,
        dw_sort_version: 0x0102_0000,
        pad_dc: 0,
        pfn_sort_get_sort_key: register_redirect_va(sort_get_sort_key_redirect as *const () as usize),
        pfn_sort_change_case: register_redirect_va(sort_change_case_redirect as *const () as usize),
        pfn_sort_compare_string: register_redirect_va(
            sort_compare_string_redirect as *const () as usize,
        ),
        pfn_sort_find_string: register_redirect_va(sort_find_string_redirect as *const () as usize),
        pfn_sort_is_defined_string: register_redirect_va(
            sort_is_defined_string_redirect as *const () as usize,
        ),
        pfn_sort_get_hash_code: register_redirect_va(
            sort_get_hash_code_redirect as *const () as usize,
        ),
    };
    guest_mem.cast::<SortingHandle>().write_unaligned(handle_struct);

    let state = Arc::new(Mutex::new(SortHandleState {
        _guest: view,
        locale_cstr: resolved_locale,
        base_collator,
        cached_collators: HashMap::new(),
    }));

    let mut handles = sort_handles().lock().unwrap_or_else(|e| e.into_inner());
    if handles.len() >= MAX_LIVE_SORT_HANDLES {
        drop(handles);
        drop(state);
        crate::teb::set_last_error(ERROR_OUTOFMEMORY);
        return null_mut();
    }
    handles.insert(guest_mem as usize, state);
    guest_mem
}

pub unsafe extern "win64" fn SortGetSearchKey(
    handle: *mut c_void,
    flags: u32,
    src: *const u16,
    cch_src: i32,
    dst: *mut u8,
    cb_dst: i32,
) -> i32 {
    // Exact parameter validation matching `IcuSortingAdapter::SortGetSearchKey` (0x3fb31..0x3fb94).
    if src.is_null()
        || cch_src == 0
        || cb_dst < 0
        || (dst.is_null() && cb_dst != 0)
        || (src as usize == dst as usize)
        || (cb_dst > 0 && !text_span(dst, cb_dst as usize, true))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    }

    // Only LINGUISTIC_IGNORECASE (0x10) and LINGUISTIC_IGNORECASE|LINGUISTIC_IGNOREDIACRITIC (0x30).
    if (flags & !(LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC)) != 0
        || (flags & LINGUISTIC_IGNORECASE) == 0
    {
        crate::teb::set_last_error(ERROR_INVALID_FLAGS);
        return -1;
    }

    let Some(arc) = pin_sort_handle(handle) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return -1;
    };

    let units = match read_sort_wide(src, cch_src) {
        Ok(v) => v,
        Err(e) => {
            crate::teb::set_last_error(e);
            return -1;
        }
    };

    let mut state = arc.lock().unwrap_or_else(|e| e.into_inner());
    let col = match state.collator_for_flags(flags) {
        Ok(c) => c,
        Err(e) => {
            crate::teb::set_last_error(e);
            return -1;
        }
    };

    let include_secondary = (flags & LINGUISTIC_IGNOREDIACRITIC) == 0;
    if include_secondary {
        let Some(get_attr) = icu_sym!(
            "ucol_getAttribute",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        ) else {
            crate::teb::set_last_error(ERROR_INTERNAL_ERROR);
            return -1;
        };
        let mut attr_err = U_ZERO_ERROR;
        if get_attr(col, UCOL_STRENGTH, &mut attr_err) == UCOL_PRIMARY {
            crate::teb::set_last_error(ERROR_INVALID_FLAGS);
            return -1;
        }
    }

    let key = match generate_prefix_search_key(include_secondary, col, &units) {
        Ok(k) => k,
        Err(icu_err) => {
            crate::teb::set_last_error(map_icu_error_to_win32(icu_err, ERROR_INTERNAL_ERROR));
            return -1;
        }
    };

    let needed = key.len() as i32;
    if cb_dst == 0 {
        return needed;
    }
    if needed > cb_dst {
        dst.write_unaligned(0);
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return -1;
    }
    for (i, &b) in key.iter().enumerate() {
        dst.wrapping_add(i).write_unaligned(b);
    }
    needed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn read_wide_string(p: *const u16) -> String {
        assert!(!p.is_null());
        let mut units = Vec::new();
        let mut i = 0usize;
        loop {
            let u = p.wrapping_add(i).read_unaligned();
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn grouping_letters_positive_and_locale_tailoring() {
        unsafe {
            let en = wide_z("en-US");
            let mut letters: *mut c_void = null_mut();
            let mut count: i32 = -1;
            assert_eq!(
                GetDefaultICUGroupingLetters(en.as_ptr(), &mut letters, &mut count),
                S_OK
            );
            assert!(!letters.is_null());
            assert_eq!(count, 28); // "!", "A".."Z", "…"

            let entries = letters.cast::<IcuGroupingLetterEntry>();
            let mut labels = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let e = entries.wrapping_add(i).read_unaligned();
                assert_eq!(e.reserved_flags, 0);
                assert_eq!(e.reserved_10, 0);
                assert_eq!(e.reserved_18, 0);
                labels.push(read_wide_string(e.letter));
            }
            assert_eq!(labels.first().map(String::as_str), Some("!"));
            assert_eq!(labels[1], "A");
            assert_eq!(labels[26], "Z");
            assert_eq!(labels.last().map(String::as_str), Some("\u{2026}"));
            CloseDefaultICUGroupingLetters(letters, count);
            // Double-close and NULL close are safe no-ops.
            CloseDefaultICUGroupingLetters(letters, count);
            CloseDefaultICUGroupingLetters(null_mut(), 5);

            // Swedish locale includes Å, Ä, Ö as dedicated grouping letters.
            let sv = wide_z("sv-SE");
            let mut sv_letters: *mut c_void = null_mut();
            let mut sv_count: i32 = 0;
            assert_eq!(
                GetDefaultICUGroupingLetters(sv.as_ptr(), &mut sv_letters, &mut sv_count),
                S_OK
            );
            assert!(sv_count >= 31);
            let sv_entries = sv_letters.cast::<IcuGroupingLetterEntry>();
            let sv_labels: Vec<String> = (0..sv_count as usize)
                .map(|i| read_wide_string(sv_entries.wrapping_add(i).read_unaligned().letter))
                .collect();
            assert!(sv_labels.iter().any(|s| s == "Å"));
            assert!(sv_labels.iter().any(|s| s == "Ä"));
            assert!(sv_labels.iter().any(|s| s == "Ö"));
            CloseDefaultICUGroupingLetters(sv_letters, sv_count);

            // GetICUGroupingLetter: ASCII, accented Latin, underflow, overflow, and Swedish tailoring.
            let cases = [
                ("en-US", "apple", "A"),
                ("en-US", "élan", "E"),
                ("en-US", "123", "!"),
                ("en-US", "\u{0391}lpha", "\u{2026}"),
                ("sv-SE", "äpple", "Ä"),
                ("es-ES", "ñandú", "Ñ"),
                ("ja-JP", "い", "あ"),
            ];
            for (loc, word, expected) in cases {
                let loc_w = wide_z(loc);
                let word_w = wide_z(word);
                let mut l1: *mut u16 = null_mut();
                let mut l2: *mut u16 = null_mut();
                assert_eq!(
                    GetICUGroupingLetter(loc_w.as_ptr(), word_w.as_ptr(), &mut l1, &mut l2),
                    S_OK
                );
                assert!(!l1.is_null() && !l2.is_null() && l1 != l2);
                assert_eq!(read_wide_string(l1), expected);
                assert_eq!(read_wide_string(l2), expected);
                crate::misc::combase::malloc::free(l1.cast());
                crate::misc::combase::malloc::free(l2.cast());
            }

            // NULL locale resolves to root ("!" / "…") without failing.
            let mut root_l1: *mut u16 = null_mut();
            let sample = wide_z("A");
            assert_eq!(
                GetICUGroupingLetter(null(), sample.as_ptr(), &mut root_l1, null_mut()),
                S_OK
            );
            assert!(!root_l1.is_null());
            crate::misc::combase::malloc::free(root_l1.cast());
        }
    }

    #[test]
    fn grouping_letters_negative_and_unaligned_inputs() {
        unsafe {
            // Non-ASCII and overlong (>= 85 chars) locale names fail with E_INVALIDARG.
            let bad_non_ascii = wide_z("en-ÜS");
            let mut out_arr: *mut c_void = 0x1234usize as *mut c_void;
            let mut out_cnt: i32 = 99;
            assert_eq!(
                GetDefaultICUGroupingLetters(bad_non_ascii.as_ptr(), &mut out_arr, &mut out_cnt),
                E_INVALIDARG
            );
            assert!(out_arr.is_null());
            assert_eq!(out_cnt, 0);

            let overlong = wide_z(&"a".repeat(LOCALE_NAME_MAX_LENGTH));
            assert_eq!(
                GetDefaultICUGroupingLetters(overlong.as_ptr(), &mut out_arr, &mut out_cnt),
                E_INVALIDARG
            );
            assert_eq!(
                GetDefaultICUGroupingLetters(null(), null_mut(), &mut out_cnt),
                E_INVALIDARG
            );

            let en = wide_z("en-US");
            let mut l1: *mut u16 = 0x5555usize as *mut u16;
            assert_eq!(
                GetICUGroupingLetter(en.as_ptr(), null(), &mut l1, null_mut()),
                E_INVALIDARG
            );
            assert!(l1.is_null());

            // Unaligned +1 byte output slots work safely.
            let mut raw = [0u8; 32];
            let unaligned_l1 = raw.as_mut_ptr().add(1).cast::<*mut u16>();
            let unaligned_l2 = raw.as_mut_ptr().add(11).cast::<*mut u16>();
            let z = wide_z("zebra");
            assert_eq!(
                GetICUGroupingLetter(en.as_ptr(), z.as_ptr(), unaligned_l1, unaligned_l2),
                S_OK
            );
            let p1 = unaligned_l1.read_unaligned();
            let p2 = unaligned_l2.read_unaligned();
            assert_eq!(read_wide_string(p1), "Z");
            assert_eq!(read_wide_string(p2), "Z");
            crate::misc::combase::malloc::free(p1.cast());
            crate::misc::combase::malloc::free(p2.cast());
        }
    }

    #[test]
    fn sort_handle_search_key_and_callbacks_positive_and_negative() {
        unsafe {
            // Negative SortGetHandle checks.
            let en = wide_z("en-US");
            crate::teb::set_last_error(0);
            assert!(SortGetHandle(en.as_ptr(), null(), 1).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);

            crate::teb::set_last_error(0);
            assert!(SortGetHandle(null(), null(), 0).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Invalid GUID (Data1 >= 109) rejected with ERROR_INVALID_PARAMETER.
            let mut bad_ver = [0u8; 0x20];
            bad_ver[0..4].copy_from_slice(&0x20u32.to_le_bytes());
            bad_ver[0x10..0x20].copy_from_slice(&BASE_ICU_VERSION_GUID);
            bad_ver[0x10..0x14].copy_from_slice(&200u32.to_le_bytes());
            crate::teb::set_last_error(0);
            assert!(SortGetHandle(en.as_ptr(), bad_ver.as_ptr().cast(), 0).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Positive handle creation + struct header + GUID lookup round-trip.
            let h_en = SortGetHandle(en.as_ptr(), null(), 0);
            assert!(!h_en.is_null());
            let hdr = h_en.cast::<SortingHandle>().read_unaligned();
            assert_eq!(hdr.dw_version, 2);
            assert_eq!(hdr.dw_sort_version, 0x0102_0000);
            assert_eq!(hdr.guid_custom_version, BASE_ICU_VERSION_GUID); // index 0 = "root"
            assert_ne!(hdr.pfn_sort_get_sort_key, 0);
            assert_ne!(hdr.pfn_sort_change_case, 0);
            assert_ne!(hdr.pfn_sort_compare_string, 0);
            assert_ne!(hdr.pfn_sort_find_string, 0);
            assert_ne!(hdr.pfn_sort_is_defined_string, 0);
            assert_ne!(hdr.pfn_sort_get_hash_code, 0);

            // Swedish handle gets jumplist index 0x55 ("sv") and can be re-opened by GUID alone.
            let sv = wide_z("sv-SE");
            let h_sv = SortGetHandle(sv.as_ptr(), null(), 0);
            assert!(!h_sv.is_null());
            let sv_hdr = h_sv.cast::<SortingHandle>().read_unaligned();
            let mut expected_sv_guid = BASE_ICU_VERSION_GUID;
            expected_sv_guid[0..4].copy_from_slice(&0x55u32.to_le_bytes());
            assert_eq!(sv_hdr.guid_custom_version, expected_sv_guid);

            let mut sv_ver = [0u8; 0x20];
            sv_ver[0..4].copy_from_slice(&0x20u32.to_le_bytes());
            sv_ver[0x10..0x20].copy_from_slice(&sv_hdr.guid_custom_version);
            let h_sv_by_guid = SortGetHandle(null(), sv_ver.as_ptr().cast(), 0);
            assert!(!h_sv_by_guid.is_null());
            SortCloseHandle(h_sv_by_guid);
            SortCloseHandle(h_sv);

            // SortGetSearchKey flag enforcement: 0 and 0x20 fail with ERROR_INVALID_FLAGS.
            let hello = wide_z("Hello");
            let mut buf = [0u8; 64];
            for bad_flag in [0u32, NORM_IGNORECASE, LINGUISTIC_IGNOREDIACRITIC, 0x100] {
                crate::teb::set_last_error(0);
                assert_eq!(
                    SortGetSearchKey(h_en, bad_flag, hello.as_ptr(), -1, buf.as_mut_ptr(), 64),
                    -1
                );
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);
            }

            // SortGetSearchKey positive: case-insensitive equality and prefix ordering.
            let lower = wide_z("hello");
            let upper = wide_z("HELLO");
            let prefix = wide_z("hel");
            let accented = wide_z("héllo");
            let mut k_lo = [0u8; 64];
            let mut k_up = [0u8; 64];
            let mut k_pre = [0u8; 64];
            let mut k_acc_sec = [0u8; 64];
            let mut k_acc_pri = [0u8; 64];
            let mut k_lo_pri = [0u8; 64];

            let preflight = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE,
                lower.as_ptr(),
                -1,
                null_mut(),
                0,
            );
            assert!(preflight > 0);

            // Insufficient buffer writes 0 to dst[0], sets ERROR_INSUFFICIENT_BUFFER, returns -1.
            let mut tiny = [0xAAu8; 4];
            crate::teb::set_last_error(0);
            assert_eq!(
                SortGetSearchKey(
                    h_en,
                    LINGUISTIC_IGNORECASE,
                    lower.as_ptr(),
                    -1,
                    tiny.as_mut_ptr(),
                    1,
                ),
                -1
            );
            assert_eq!(tiny[0], 0);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);

            let n_lo = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE,
                lower.as_ptr(),
                -1,
                k_lo.as_mut_ptr(),
                64,
            );
            let n_up = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE,
                upper.as_ptr(),
                -1,
                k_up.as_mut_ptr(),
                64,
            );
            let n_pre = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE,
                prefix.as_ptr(),
                -1,
                k_pre.as_mut_ptr(),
                64,
            );
            let n_acc_sec = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE,
                accented.as_ptr(),
                -1,
                k_acc_sec.as_mut_ptr(),
                64,
            );
            assert_eq!(n_lo, preflight);
            assert_eq!(n_lo, n_up);
            assert_eq!(&k_lo[..n_lo as usize], &k_up[..n_up as usize]);
            assert!(n_pre > 0 && n_pre < n_lo);
            assert!(k_lo[..n_lo as usize].starts_with(&k_pre[..n_pre as usize]));
            assert_ne!(&k_lo[..n_lo as usize], &k_acc_sec[..n_acc_sec as usize]);

            // With LINGUISTIC_IGNOREDIACRITIC (0x30), "hello" and "héllo" match identically.
            let n_lo_pri = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC,
                lower.as_ptr(),
                -1,
                k_lo_pri.as_mut_ptr(),
                64,
            );
            let n_acc_pri = SortGetSearchKey(
                h_en,
                LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC,
                accented.as_ptr(),
                -1,
                k_acc_pri.as_mut_ptr(),
                64,
            );
            assert!(n_lo_pri > 0);
            assert_eq!(n_lo_pri, n_acc_pri);
            assert_eq!(&k_lo_pri[..n_lo_pri as usize], &k_acc_pri[..n_acc_pri as usize]);

            // Exercise the handle's redirect callbacks directly as kernelbase.dll does.
            assert_eq!(
                sort_compare_string_redirect(
                    h_en,
                    NORM_IGNORECASE,
                    lower.as_ptr(),
                    -1,
                    upper.as_ptr(),
                    -1,
                    null_mut(),
                    0,
                ),
                2
            );
            assert_eq!(
                sort_is_defined_string_redirect(h_en, COMPARE_STRING_FN, 0, lower.as_ptr(), -1),
                1
            );
            let lone_surrogate = [0xD800u16];
            assert_eq!(
                sort_is_defined_string_redirect(
                    h_en,
                    COMPARE_STRING_FN,
                    0,
                    lone_surrogate.as_ptr(),
                    1,
                ),
                0
            );
            let mut hash1 = 0i32;
            let mut hash2 = 0i32;
            let h1 = sort_get_hash_code_redirect(
                h_en,
                NORM_IGNORECASE,
                lower.as_ptr(),
                -1,
                &mut hash1,
            );
            let h2 = sort_get_hash_code_redirect(
                h_en,
                NORM_IGNORECASE,
                upper.as_ptr(),
                -1,
                &mut hash2,
            );
            assert_ne!(h1, 0);
            assert_eq!(h1, h2);
            assert_eq!(hash1, h1);

            // Close handle and verify post-close rejection + safe double-close.
            SortCloseHandle(h_en);
            SortCloseHandle(h_en);
            SortCloseHandle(null_mut());
            crate::teb::set_last_error(0);
            assert_eq!(
                SortGetSearchKey(
                    h_en,
                    LINGUISTIC_IGNORECASE,
                    lower.as_ptr(),
                    -1,
                    k_lo.as_mut_ptr(),
                    64,
                ),
                -1
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }
}
