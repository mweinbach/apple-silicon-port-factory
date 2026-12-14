//! Guest-local `kernelbase.dll` legacy NLS exports replacing Wine 12 stub rows
//! in `db/wine12_exports.tsv`:
//!
//! - `GetCPHashNode`
//! - `NlsGetACPFromLocale`
//! - `SpecialMBToWC`
//! - `NlsIsUserDefaultLocale`
//! - `NlsWriteEtwEvent`
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p` and `-d --no-show-raw-insn --print-imm-hex`
//! against Microsoft Windows 7 SP1 x64 `kernelbase.dll` (`6.1.7601.17514`, MSDL key
//! `4CE7C78C6b000`, SHA-256 `21aa4779fc21e762178517268c95467238c92851ad9160bffc36b2379c58337f`)
//! and corroborated against retail Windows 10/11 x64 `kernelbase.dll` (SHA-256
//! `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`) and retail x64
//! `kernel32.dll` (SHA-256 `260be62fcbc788d7fc312629059ef6563aebc4089fee0169d71fdeac93bacca7`):
//!
//! - `GetCPHashNode` (Win7 ord `#190` RVA `0x1bd0`, `MakeCPHashNode` RVA `0x39c60`,
//!   `AllocCPHashNode` RVA `0x35a80`; Win10 ord `#469` RVA `0xd800`):
//!   `NTSTATUS WINAPI GetCPHashNode(UINT CodePage, PCP_HASH *ppNode)`.
//!   Remaps `0xCAED` (`51949`) -> `0x51D5` (`20949`), `0x96C6` (`38598`) -> `0x6FB6` (`28598`),
//!   and `3` (`CP_THREAD_ACP`) -> thread locale's `LOCALE_IDEFAULTANSICODEPAGE`. Loads the
//!   guest code-page `.nls` section via `ntdll::NtGetNlsSectionPtr(11, cp, ...)` and caches a
//!   process-lifetime `CP_HASH` node (`+0x00 CodePage`, `+0x08 pfnCPProc`, `+0x10 pCPInfo`,
//!   `+0x18 pMBTbl`, `+0x20 pGlyphTbl`, `+0x28 pDBCSRanges`, `+0x30 pDBCSOffsets`, `+0x38 pWC`,
//!   `+0x40 hDll / Win7 pNext = NULL`, `+0x48 Win10 pNext = NULL`). Zeroes `*ppNode` on failure
//!   and preserves LastError.
//!
//! - `NlsGetACPFromLocale` (Win7 ord `#443` RVA `0x457b0`; Win10 ord `#1115` RVA `0x13df30`;
//!   corroborated by `kernel32.dll` helper at RVA `0x1c050`):
//!   `PCP_HASH WINAPI NlsGetACPFromLocale(LCID Locale, DWORD dwFlags)`.
//!   Returns the cached `GetACP()` `CP_HASH` node when `dwFlags & 0x6000_0000 != 0`
//!   (`LOCALE_USE_CP_ACP | LOCALE_RETURN_NUMBER`) or `Locale == LOCALE_SYSTEM_DEFAULT` (`0x800`).
//!   Otherwise validates `Locale` via `NlsValidateLocale`, queries `LOCALE_IDEFAULTANSICODEPAGE`
//!   (falling back to `GetACP()` when `0` for Unicode-only locales, returning `NULL` without
//!   setting LastError for `CP_UTF8` `65001`), and resolves the `CP_HASH` node via `GetCPHashNode`.
//!   Sets `ERROR_INVALID_PARAMETER` on invalid locale or unavailable code page; preserves
//!   LastError on success.
//!
//! - `SpecialMBToWC` (Win7 ord `#561` RVA `0x2ab0`, cold paths RVA `0x2763b..0x278b4`;
//!   corroborated by `kernel32.dll!GetNumberFormatA` helper call site at RVA `0x1bf55`;
//!   retired to 3-byte `xor eax, eax; ret` in newer Win10/11 `kernelbase.dll` RVA `0x122720`):
//!   `int WINAPI SpecialMBToWC(PCP_HASH pHashN, DWORD dwFlags, LPCSTR lpMultiByteStr, int cbMultiByte, LPWSTR lpWideCharStr, int cchWideChar)`.
//!   Translates `cbMultiByte` bytes using `pHashN->pCPInfo`, `pHashN->pMBTbl`, and (for DBCS
//!   when `MaxCharSize != 1`) `pHashN->pDBCSOffsets`. Supports size-query mode (`cchWideChar == 0`
//!   or `lpWideCharStr == NULL`), flag bit `0x8` (`0xFFFF` sentinel on unmapped/default-collision
//!   or single-byte PUA `0xE000..=0xF8FF`, and on truncated/NUL-trailed DBCS lead bytes), and
//!   returns `0` with `ERROR_INSUFFICIENT_BUFFER` (`122`) if `cchWideChar` is too small.
//!
//! - `NlsIsUserDefaultLocale` (Win7 ord `#445` RVA `0xcfb0`; Win10 ord `#1117` RVA `0x50ca0`;
//!   corroborated by `kernel32.dll` call sites RVA `0x11314`, `0x14021`):
//!   `BOOL WINAPI NlsIsUserDefaultLocale(const void *pLocaleToken)`.
//!   Compares `pLocaleToken` by pointer identity against the current user-default locale token
//!   from `kernel32::string::internal::NlsValidateLocale(&mut LOCALE_USER_DEFAULT, 0)` without
//!   dereferencing `pLocaleToken`, preserving LastError.
//!
//! - `NlsWriteEtwEvent` (Win7 ord `#449` RVA `0x2e560`, provider GUID
//!   `{3aa52b8b-6357-4c18-a92e-b53fb177853b}` at RVA `0x53c20`; removed in Win10):
//!   `ULONG WINAPI NlsWriteEtwEvent(REGHANDLE RegHandle, PCEVENT_DESCRIPTOR EventDescriptor, ULONG UserDataCount, PEVENT_DATA_DESCRIPTOR UserData)`.
//!   Validates guest `EventDescriptor` and `UserData` buffers, emits directly via
//!   `ntdll::EtwEventWrite` when `RegHandle != 0`, or temporarily registers the Win7 NLS ETW
//!   provider GUID via `ntdll::EtwEventRegister`, writes, and unregisters via
//!   `advapi32::EventUnregister` when `RegHandle == 0`.
//!
//! # Excluded exports and limitations
//! - `GetFallbackDisplayName` (Win7 `#224` RVA `0x36e80`; Win10 `#590` RVA `0xc2600`)
//!   dereferences `LOC_HASH` at build-specific offsets (`+0x20` on Win7, `+0x28` on Win10)
//!   plus `+0x30` (`locale.nls` string pool), conflicting with `kernel32::string::internal::NlsValidateLocale`'s
//!   flat `0x148`-byte Wine `NLS_LOCALE_DATA` token.
//! - `GetUserInfo` (Win7 `#333` RVA `0x10840`; Win10 `#878` RVA `0x13e0a0`) and
//!   `GetUserInfoWord` (Win7 `#334` RVA `0xcd40`; Win10 `#879` RVA `0x13e0d0`) take
//!   Windows-build-private byte offsets into `NLS_USER_INFO` (`0x5e4` bytes on Win7 vs
//!   `0x694` bytes on Win10) plus `LOC_HASH` pointer identity.
//! - `GetEraNameCountedString` (Win7 `#220` RVA `0x43500`; Win10 `#582` RVA `0x87070`) takes
//!   Windows' private `PCALINFO` / `locale.nls` / `g_JapaneseEraTable` pointers and changed
//!   its 4th argument ABI incompatibly between Win7 (`BOOL bAbbrev`) and Win10 (`CALTYPE`).
//! - `GetNamedLocaleHashNode`, `GetLocaleInfoHelper`, `GetCalendar`, `GetPtrCalData`,
//!   `GetPtrCalDataArray` depend on the same private `LOC_HASH`/`CALINFO`/`locale.nls` layouts.
//! - `GetStringTableEntry` requires `winnlsres.dll` (absent from builtins).
//! - `InvalidateTzSpecificCache` (Win7 `#388` RVA `0x3d890`) has no backing timezone cache in
//!   `kernel32::time::zones` and is omitted rather than implemented as a no-op.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use crate::advapi32;
use crate::kernel32::{guest, memory, string};
use crate::ntdll::{
    self, STATUS_INVALID_PARAMETER, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, GUID, LPCSTR, LPWSTR, NTSTATUS, TRUE};

const NLS_SECTION_CODEPAGE: u32 = 11;
const CP_THREAD_ACP: u32 = 3;
const CP_UTF8: u32 = 65001;
const CP_EUC_KR_ALIAS: u32 = 0xCAED; // 51949 -> 20949 (0x51D5)
const CP_EUC_KR_TABLE: u32 = 0x51D5;
const CP_ISO_HEBREW_ALIAS: u32 = 0x96C6; // 38598 -> 28598 (0x6FB6)
const CP_ISO_HEBREW_TABLE: u32 = 0x6FB6;

const LOCALE_USER_DEFAULT: u32 = 0x0400;
const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;
const LOCALE_IDEFAULTANSICODEPAGE: u32 = 0x0000_1004;
const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
const USE_ACP_FLAGS_MASK: u32 = 0x6000_0000; // LOCALE_USE_CP_ACP | LOCALE_RETURN_NUMBER

const SPECIAL_MB_ERR_FLAG: u32 = 0x0000_0008;
const SPECIAL_MB_INVALID_WCHAR: u16 = 0xFFFF;
const PUA_START: u16 = 0xE000;
const PUA_END: u16 = 0xF8FF;

const MAX_ETW_DATA_COUNT: u32 = 128;
const ETW_DESCRIPTOR_SIZE: usize = 16;
const ETW_DATA_DESCRIPTOR_SIZE: usize = 16;

// Win7 SP1 x64 kernelbase.dll RVA 0x53c20: {3aa52b8b-6357-4c18-a92e-b53fb177853b}
const NLS_ETW_PROVIDER_GUID: GUID = GUID {
    data1: 0x3aa5_2b8b,
    data2: 0x6357,
    data3: 0x4c18,
    data4: [0xa9, 0x2e, 0xb5, 0x3f, 0xb1, 0x77, 0x85, 0x3b],
};

#[repr(C)]
struct CpHashNode {
    code_page: u32,
    _pad: u32,
    pfn_cp_proc: *const c_void,
    p_cp_info: *const u16,
    p_mb_tbl: *const u16,
    p_glyph_tbl: *const u16,
    p_dbcs_ranges: *const u16,
    p_dbcs_offsets: *const u16,
    p_wc: *const c_void,
    h_dll: *const c_void,
    p_next: *const CpHashNode,
}

const _: () = {
    assert!(size_of::<CpHashNode>() == 0x50);
    assert!(offset_of!(CpHashNode, code_page) == 0x00);
    assert!(offset_of!(CpHashNode, pfn_cp_proc) == 0x08);
    assert!(offset_of!(CpHashNode, p_cp_info) == 0x10);
    assert!(offset_of!(CpHashNode, p_mb_tbl) == 0x18);
    assert!(offset_of!(CpHashNode, p_glyph_tbl) == 0x20);
    assert!(offset_of!(CpHashNode, p_dbcs_ranges) == 0x28);
    assert!(offset_of!(CpHashNode, p_dbcs_offsets) == 0x30);
    assert!(offset_of!(CpHashNode, p_wc) == 0x38);
    assert!(offset_of!(CpHashNode, h_dll) == 0x40);
    assert!(offset_of!(CpHashNode, p_next) == 0x48);
};

struct CachedCpNode {
    node: Box<CpHashNode>,
}

// SAFETY: `CpHashNode` fields are immutable pointers into read-only process-lifetime
// NLS section mappings returned by `NtGetNlsSectionPtr(11, ...)` and are never freed.
unsafe impl Send for CachedCpNode {}

static CP_HASH_CACHE: OnceLock<Mutex<BTreeMap<u32, CachedCpNode>>> = OnceLock::new();

fn cp_cache() -> &'static Mutex<BTreeMap<u32, CachedCpNode>> {
    CP_HASH_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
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

unsafe fn read_u16_at(base: usize, word_index: usize, byte_len: usize) -> Option<u16> {
    let byte_off = word_index.checked_mul(2)?;
    let end = byte_off.checked_add(2)?;
    if end > byte_len {
        return None;
    }
    let ptr = base.checked_add(byte_off)? as *const u8;
    guest::read::<2>(ptr).ok().map(u16::from_le_bytes)
}

unsafe fn build_cp_hash_node(
    code_page: u32,
    section_base: usize,
    section_size: usize,
) -> Option<Box<CpHashNode>> {
    if section_base == 0 || section_size < 28 {
        return None;
    }
    let header_words = usize::from(read_u16_at(section_base, 0, section_size)?);
    if header_words < 13 {
        return None;
    }
    let mb_start = header_words.checked_add(1)?;
    let glyph_flag_word = mb_start.checked_add(256)?;
    let glyph_flag = read_u16_at(section_base, glyph_flag_word, section_size)?;

    let (p_glyph_tbl, dbcs_ranges_word) = if glyph_flag != 0 {
        let glyph_word = glyph_flag_word.checked_add(1)?;
        let after_glyph = glyph_word.checked_add(256)?;
        if after_glyph.checked_mul(2)? > section_size {
            return None;
        }
        (
            section_base.checked_add(glyph_word * 2)? as *const u16,
            after_glyph,
        )
    } else {
        (null(), glyph_flag_word.checked_add(1)?)
    };

    let dbcs_ranges = read_u16_at(section_base, dbcs_ranges_word, section_size)?;
    let p_dbcs_offsets = if dbcs_ranges > 0 {
        let offsets_word = dbcs_ranges_word.checked_add(1)?;
        let offsets_end = offsets_word.checked_add(256)?.checked_mul(2)?;
        if offsets_end > section_size {
            return None;
        }
        section_base.checked_add(offsets_word * 2)? as *const u16
    } else {
        null()
    };

    let wc_rel_words = usize::from(read_u16_at(section_base, header_words, section_size)?);
    let wc_word = header_words.checked_add(wc_rel_words)?.checked_add(1)?;
    if wc_word.checked_mul(2)? > section_size {
        return None;
    }

    let p_cp_info = section_base.checked_add(2)? as *const u16;
    let p_mb_tbl = section_base.checked_add(mb_start * 2)? as *const u16;
    let p_dbcs_ranges = section_base.checked_add(dbcs_ranges_word * 2)? as *const u16;
    let p_wc = section_base.checked_add(wc_word * 2)? as *const c_void;

    Some(Box::new(CpHashNode {
        code_page,
        _pad: 0,
        pfn_cp_proc: null(),
        p_cp_info,
        p_mb_tbl,
        p_glyph_tbl,
        p_dbcs_ranges,
        p_dbcs_offsets,
        p_wc,
        h_dll: null(),
        p_next: null(),
    }))
}

unsafe fn locale_default_acp(mut lcid: u32) -> Option<u32> {
    if string::internal::NlsValidateLocale(&mut lcid, 0).is_null() {
        return None;
    }
    let mut acp: u32 = 0;
    let written = string::GetLocaleInfoW(
        lcid,
        LOCALE_IDEFAULTANSICODEPAGE | LOCALE_NOUSEROVERRIDE | LOCALE_RETURN_NUMBER,
        (&mut acp as *mut u32).cast(),
        2,
    );
    (written > 0).then_some(acp)
}

unsafe fn resolve_cp_for_hash_node(code_page: u32) -> u32 {
    match code_page {
        CP_EUC_KR_ALIAS => CP_EUC_KR_TABLE,
        CP_ISO_HEBREW_ALIAS => CP_ISO_HEBREW_TABLE,
        CP_THREAD_ACP => locale_default_acp(string::GetThreadLocale()).unwrap_or(CP_THREAD_ACP),
        other => other,
    }
}

unsafe fn lookup_or_create_cp_node(code_page: u32) -> Result<*const CpHashNode, NTSTATUS> {
    let resolved = resolve_cp_for_hash_node(code_page);
    {
        let cache = crate::thread::defer_lock(cp_cache());
        if let Some(entry) = cache.get(&resolved) {
            return Ok(entry.node.as_ref() as *const CpHashNode);
        }
    }

    let mut base: *mut c_void = null_mut();
    let mut size: usize = 0;
    let status = ntdll::NtGetNlsSectionPtr(
        NLS_SECTION_CODEPAGE,
        resolved,
        null_mut(),
        &mut base,
        &mut size,
    );
    if status < 0 {
        return Err(status);
    }

    let built = build_cp_hash_node(resolved, base as usize, size).ok_or_else(|| {
        crate::kernel32::file::UnmapViewOfFile(base.cast());
        STATUS_OBJECT_NAME_NOT_FOUND
    })?;

    let mut cache = crate::thread::defer_lock(cp_cache());
    if let Some(existing) = cache.get(&resolved) {
        crate::kernel32::file::UnmapViewOfFile(base.cast());
        return Ok(existing.node.as_ref() as *const CpHashNode);
    }
    let ptr = built.as_ref() as *const CpHashNode;
    cache.insert(resolved, CachedCpNode { node: built });
    Ok(ptr)
}

pub unsafe extern "win64" fn GetCPHashNode(
    code_page: u32,
    pp_node: *mut *const c_void,
) -> NTSTATUS {
    let _preserve = LastErrorGuard::save();
    if pp_node.is_null() || guest::write(pp_node, &0usize.to_le_bytes()).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    match lookup_or_create_cp_node(code_page) {
        Ok(node) => {
            if guest::write(pp_node, &(node as usize).to_le_bytes()).is_err() {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_SUCCESS
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn NlsGetACPFromLocale(locale: u32, flags: u32) -> *const c_void {
    let saved_error = teb::last_error();
    let target_cp = if (flags & USE_ACP_FLAGS_MASK) != 0 || locale == LOCALE_SYSTEM_DEFAULT {
        string::GetACP()
    } else {
        let Some(acp) = locale_default_acp(locale) else {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return null();
        };
        if acp == 0 {
            string::GetACP()
        } else {
            acp
        }
    };

    // A UTF-8 system ACP has no SBCS/DBCS translation tables either.
    if target_cp == CP_UTF8 {
        teb::set_last_error(saved_error);
        return null();
    }
    match lookup_or_create_cp_node(target_cp) {
        Ok(node) => {
            teb::set_last_error(saved_error);
            node.cast()
        }
        Err(_) => {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            null()
        }
    }
}

unsafe fn read_guest_bytes(src: *const u8, len: usize) -> Result<Vec<u8>, u32> {
    if len > 16 * 1024 * 1024 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    if src.is_null() || !memory::guest_io_accessible(src as usize, len, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let mut buf = vec![0u8; len];
    memory::read_guest_io_bytes(src, &mut buf).map_err(|_| err::ERROR_NOACCESS)?;
    Ok(buf)
}

unsafe fn read_guest_u16_table(src: *const u16, count: usize) -> Result<Vec<u16>, u32> {
    let bytes = count.checked_mul(2).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let raw = read_guest_bytes(src.cast(), bytes)?;
    Ok(raw
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect())
}

unsafe fn read_guest_u16(ptr: *const u16) -> Result<u16, u32> {
    guest::read::<2>(ptr.cast()).map(u16::from_le_bytes)
}

pub unsafe extern "win64" fn SpecialMBToWC(
    p_hash: *const c_void,
    dw_flags: u32,
    lp_multi_byte: LPCSTR,
    cb_multi_byte: i32,
    lp_wide_char: LPWSTR,
    cch_wide_char: i32,
) -> i32 {
    if p_hash.is_null() || cb_multi_byte < 0 || cch_wide_char < 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    // Read the common Win7/Win10 prefix (0x00..0x38) of CP_HASH safely.
    let node_raw = match guest::read::<0x38>(p_hash.cast()) {
        Ok(raw) => raw,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };
    let read_ptr = |off: usize| -> usize {
        usize::from_le_bytes(node_raw[off..off + 8].try_into().unwrap())
    };
    let p_cp_info = read_ptr(0x10) as *const u16;
    let p_mb_tbl = read_ptr(0x18) as *const u16;
    let p_dbcs_offsets = read_ptr(0x30) as *const u16;

    if p_cp_info.is_null() || p_mb_tbl.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    let cp_info_raw = match guest::read::<12>(p_cp_info.cast()) {
        Ok(raw) => raw,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };
    let max_char_size = u16::from_le_bytes([cp_info_raw[2], cp_info_raw[3]]);
    let uni_default = u16::from_le_bytes([cp_info_raw[6], cp_info_raw[7]]);
    let trans_uni_default = u16::from_le_bytes([cp_info_raw[10], cp_info_raw[11]]);

    if cb_multi_byte == 0 {
        return 0;
    }
    if lp_multi_byte.is_null() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    let input = match read_guest_bytes(lp_multi_byte, cb_multi_byte as usize) {
        Ok(bytes) => bytes,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };

    let dbcs_lead_offsets = if max_char_size != 1 && !p_dbcs_offsets.is_null() {
        match read_guest_u16_table(p_dbcs_offsets, 256) {
            Ok(tbl) => Some(tbl),
            Err(code) => {
                teb::set_last_error(code);
                return 0;
            }
        }
    } else {
        None
    };

    // Size-query mode (Win7 RVA 0x2ab0 -> 0x27852): cchWideChar == 0 or lpWideCharStr == NULL.
    if cch_wide_char == 0 || lp_wide_char.is_null() {
        if max_char_size == 1 {
            return cb_multi_byte;
        }
        let mut count: i32 = 0;
        let mut i = 0usize;
        while i < input.len() {
            let lead_off = dbcs_lead_offsets
                .as_ref()
                .map_or(0, |tbl| tbl[usize::from(input[i])]);
            if lead_off != 0 && i + 1 < input.len() && input[i + 1] != 0 {
                i += 2;
            } else {
                i += 1;
            }
            count += 1;
        }
        return count;
    }

    let mb_tbl = match read_guest_u16_table(p_mb_tbl, 256) {
        Ok(tbl) => tbl,
        Err(code) => {
            teb::set_last_error(code);
            return 0;
        }
    };

    let check_invalid = (dw_flags & SPECIAL_MB_ERR_FLAG) != 0;
    let out_cap = cch_wide_char as usize;
    let mut out_units = Vec::with_capacity(input.len().min(out_cap));
    let mut i = 0usize;

    if max_char_size == 1 {
        let count = input.len().min(out_cap);
        for &b in &input[..count] {
            let mut wc = mb_tbl[usize::from(b)];
            if check_invalid {
                let unmapped = wc == uni_default && u16::from(b) != trans_uni_default;
                let pua = (PUA_START..=PUA_END).contains(&wc);
                if unmapped || pua {
                    wc = SPECIAL_MB_INVALID_WCHAR;
                }
            }
            out_units.push(wc);
        }
        i = count;
    } else {
        while i < input.len() && out_units.len() < out_cap {
            let b = input[i];
            let lead_off = dbcs_lead_offsets
                .as_ref()
                .map_or(0, |tbl| tbl[usize::from(b)]);
            if lead_off != 0 {
                if i + 1 >= input.len() || input[i + 1] == 0 {
                    out_units.push(if check_invalid {
                        SPECIAL_MB_INVALID_WCHAR
                    } else {
                        uni_default
                    });
                    i += 1;
                } else {
                    let trail = input[i + 1];
                    let entry_index = usize::from(lead_off) + usize::from(trail);
                    let entry_ptr = match (p_dbcs_offsets as usize).checked_add(entry_index * 2) {
                        Some(addr) => addr as *const u16,
                        None => {
                            teb::set_last_error(err::ERROR_NOACCESS);
                            return 0;
                        }
                    };
                    let mut wc = match read_guest_u16(entry_ptr) {
                        Ok(unit) => unit,
                        Err(code) => {
                            teb::set_last_error(code);
                            return 0;
                        }
                    };
                    if check_invalid {
                        let mb_pair = (u16::from(b) << 8) | u16::from(trail);
                        if wc == uni_default && mb_pair != trans_uni_default {
                            wc = SPECIAL_MB_INVALID_WCHAR;
                        }
                    }
                    out_units.push(wc);
                    i += 2;
                }
            } else {
                let mut wc = mb_tbl[usize::from(b)];
                if check_invalid {
                    let unmapped = wc == uni_default && u16::from(b) != trans_uni_default;
                    let pua = (PUA_START..=PUA_END).contains(&wc);
                    if unmapped || pua {
                        wc = SPECIAL_MB_INVALID_WCHAR;
                    }
                }
                out_units.push(wc);
                i += 1;
            }
        }
    }

    let mut out_bytes = Vec::with_capacity(out_units.len() * 2);
    for unit in &out_units {
        out_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if let Err(code) = guest::write(lp_wide_char, &out_bytes) {
        teb::set_last_error(code);
        return 0;
    }

    if i < input.len() {
        teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    out_units.len() as i32
}

pub unsafe extern "win64" fn NlsIsUserDefaultLocale(locale_token: *const c_void) -> BOOL {
    let _preserve = LastErrorGuard::save();
    if locale_token.is_null() {
        return FALSE;
    }
    let mut user_lcid = LOCALE_USER_DEFAULT;
    let user_token = string::internal::NlsValidateLocale(&mut user_lcid, 0);
    if !user_token.is_null() && locale_token == user_token.cast() {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn NlsWriteEtwEvent(
    reg_handle: u64,
    event_descriptor: *const c_void,
    user_data_count: u32,
    user_data: *const c_void,
) -> u32 {
    if event_descriptor.is_null()
        || user_data_count > MAX_ETW_DATA_COUNT
        || (user_data_count != 0 && user_data.is_null())
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(event_descriptor as usize, ETW_DESCRIPTOR_SIZE, false) {
        return err::ERROR_INVALID_PARAMETER;
    }
    if user_data_count != 0 {
        let Some(data_bytes) = (user_data_count as usize).checked_mul(ETW_DATA_DESCRIPTOR_SIZE)
        else {
            return err::ERROR_INVALID_PARAMETER;
        };
        if !memory::guest_io_accessible(user_data as usize, data_bytes, false) {
            return err::ERROR_INVALID_PARAMETER;
        }
    }

    if reg_handle != 0 {
        return ntdll::EtwEventWrite(reg_handle, event_descriptor, user_data_count, user_data);
    }

    let mut temp_handle: u64 = 0;
    let reg_rc = ntdll::EtwEventRegister(
        &NLS_ETW_PROVIDER_GUID,
        null(),
        null_mut(),
        &mut temp_handle,
    );
    if reg_rc != err::ERROR_SUCCESS {
        return reg_rc;
    }
    let write_rc = ntdll::EtwEventWrite(temp_handle, event_descriptor, user_data_count, user_data);
    let unreg_rc = advapi32::EventUnregister(temp_handle);
    if write_rc != err::ERROR_SUCCESS {
        write_rc
    } else {
        unreg_rc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_cp_hash_node_and_special_mb_to_wc_sbcs_and_dbcs() {
        unsafe {
            let _: unsafe extern "win64" fn(u32, *mut *const c_void) -> NTSTATUS = GetCPHashNode;
            let _: unsafe extern "win64" fn(u32, u32) -> *const c_void = NlsGetACPFromLocale;
            let _: unsafe extern "win64" fn(
                *const c_void,
                u32,
                LPCSTR,
                i32,
                LPWSTR,
                i32,
            ) -> i32 = SpecialMBToWC;

            teb::set_last_error(0x1337);

            // Odd-aligned output pointer receives stable CP 1252 node.
            let mut out_raw = [0xAAu8; 10];
            let out_odd = out_raw.as_mut_ptr().add(1).cast::<*const c_void>();
            assert_eq!(GetCPHashNode(1252, out_odd), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1337);
            assert_eq!(out_raw[0], 0xAA);
            assert_eq!(out_raw[9], 0xAA);

            let node_1252 = usize::from_le_bytes(out_raw[1..9].try_into().unwrap()) as *const CpHashNode;
            assert!(!node_1252.is_null());
            assert_eq!((*node_1252).code_page, 1252);
            assert!(!(*node_1252).p_cp_info.is_null());
            assert!(!(*node_1252).p_mb_tbl.is_null());
            assert!((*node_1252).p_dbcs_offsets.is_null());
            assert_eq!(*(*node_1252).p_cp_info.add(1), 1);

            // Repeat lookup returns identical cached pointer.
            let mut again: *const c_void = null();
            assert_eq!(GetCPHashNode(1252, &mut again), STATUS_SUCCESS);
            assert_eq!(again, node_1252.cast());

            // Alias remapping: 38598 (0x96C6) -> 28598 (0x6FB6), 51949 (0xCAED) -> 20949 (0x51D5).
            let mut node_heb: *const c_void = null();
            assert_eq!(GetCPHashNode(CP_ISO_HEBREW_ALIAS, &mut node_heb), STATUS_SUCCESS);
            assert!(!node_heb.is_null());
            assert_eq!((*(node_heb as *const CpHashNode)).code_page, CP_ISO_HEBREW_TABLE);

            let mut node_kr: *const c_void = null();
            assert_eq!(GetCPHashNode(CP_EUC_KR_ALIAS, &mut node_kr), STATUS_SUCCESS);
            assert!(!node_kr.is_null());
            assert_eq!((*(node_kr as *const CpHashNode)).code_page, CP_EUC_KR_TABLE);

            // CP_THREAD_ACP (3) resolves to current thread locale's ANSI code page.
            let mut thread_cp_node: *const c_void = null();
            assert_eq!(GetCPHashNode(CP_THREAD_ACP, &mut thread_cp_node), STATUS_SUCCESS);
            assert!(!thread_cp_node.is_null());

            // Negative cases: null/unwritable out ptr, invalid code page, UTF-8.
            assert_eq!(GetCPHashNode(1252, null_mut()), STATUS_INVALID_PARAMETER);
            let mut bad_out: *const c_void = 0x1234 as *const c_void;
            assert_ne!(GetCPHashNode(0, &mut bad_out), STATUS_SUCCESS);
            assert!(bad_out.is_null());
            bad_out = 0x1234 as *const c_void;
            assert_ne!(GetCPHashNode(CP_UTF8, &mut bad_out), STATUS_SUCCESS);
            assert!(bad_out.is_null());
            assert_eq!(teb::last_error(), 0x1337);

            // SpecialMBToWC on SBCS CP 1252: "A€" (0x41, 0x80 -> 'A', U+20AC).
            let src = [0x41u8, 0x80u8, 0x81u8];
            assert_eq!(SpecialMBToWC(node_1252.cast(), 0, src.as_ptr(), 2, null_mut(), 0), 2);
            let mut wraw = [0xCCu8; 10];
            let wodd = wraw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SpecialMBToWC(node_1252.cast(), 0, src.as_ptr(), 2, wodd, 4), 2);
            assert_eq!(u16::from_le_bytes([wraw[1], wraw[2]]), b'A' as u16);
            assert_eq!(u16::from_le_bytes([wraw[3], wraw[4]]), 0x20AC);
            assert_eq!(wraw[0], 0xCC);

            // Insufficient buffer sets ERROR_INSUFFICIENT_BUFFER and returns 0.
            assert_eq!(SpecialMBToWC(node_1252.cast(), 0, src.as_ptr(), 2, wodd, 1), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            // DBCS CP 932 (Shift-JIS): 0x82 0xA0 -> U+3042 ('あ'), followed by 'A' (0x41).
            let mut node_932: *const c_void = null();
            assert_eq!(GetCPHashNode(932, &mut node_932), STATUS_SUCCESS);
            assert!(!node_932.is_null());
            let sjis = [0x82u8, 0xA0u8, 0x41u8];
            assert_eq!(SpecialMBToWC(node_932, 0, sjis.as_ptr(), 3, null_mut(), 0), 2);
            let mut w932 = [0u16; 4];
            assert_eq!(SpecialMBToWC(node_932, 0, sjis.as_ptr(), 3, w932.as_mut_ptr(), 4), 2);
            assert_eq!(w932[0], 0x3042);
            assert_eq!(w932[1], b'A' as u16);

            // Truncated lead byte with flag 0x8 maps to 0xFFFF.
            let lone_lead = [0x82u8];
            assert_eq!(
                SpecialMBToWC(node_932, SPECIAL_MB_ERR_FLAG, lone_lead.as_ptr(), 1, w932.as_mut_ptr(), 4),
                1
            );
            assert_eq!(w932[0], SPECIAL_MB_INVALID_WCHAR);

            // Invalid arguments fail cleanly.
            assert_eq!(SpecialMBToWC(null(), 0, src.as_ptr(), 1, w932.as_mut_ptr(), 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SpecialMBToWC(node_1252.cast(), 0, src.as_ptr(), -1, w932.as_mut_ptr(), 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn nls_get_acp_from_locale_and_is_user_default_locale() {
        unsafe {
            let _: unsafe extern "win64" fn(u32, u32) -> *const c_void = NlsGetACPFromLocale;
            let _: unsafe extern "win64" fn(*const c_void) -> BOOL = NlsIsUserDefaultLocale;

            teb::set_last_error(0x4242);
            let node_en = NlsGetACPFromLocale(0x0409, 0) as *const CpHashNode;
            assert!(!node_en.is_null());
            assert_eq!((*node_en).code_page, 1252);
            assert_eq!(teb::last_error(), 0x4242);

            let node_ja = NlsGetACPFromLocale(0x0411, 0) as *const CpHashNode;
            assert!(!node_ja.is_null());
            assert_eq!((*node_ja).code_page, 932);

            // LOCALE_USE_CP_ACP overrides locale code page with system ACP.
            let node_ja_acp = NlsGetACPFromLocale(0x0411, 0x4000_0000) as *const CpHashNode;

            // LOCALE_SYSTEM_DEFAULT returns system ACP node.
            let node_sys = NlsGetACPFromLocale(LOCALE_SYSTEM_DEFAULT, 0) as *const CpHashNode;

            // Unicode-only locale (hi-IN 0x0439) falls back to system ACP.
            let node_hi = NlsGetACPFromLocale(0x0439, 0) as *const CpHashNode;
            for node in [node_ja_acp, node_sys, node_hi] {
                if string::GetACP() == CP_UTF8 {
                    assert!(node.is_null());
                } else {
                    assert!(!node.is_null());
                    assert_eq!((*node).code_page, string::GetACP());
                }
            }
            assert_eq!(teb::last_error(), 0x4242);

            // Invalid LCID returns NULL and sets ERROR_INVALID_PARAMETER.
            assert!(NlsGetACPFromLocale(0xDEAD, 0).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // NlsIsUserDefaultLocale matches NlsValidateLocale tokens and preserves LastError.
            teb::set_last_error(0x5151);
            let mut def_lcid = LOCALE_USER_DEFAULT;
            let def_tok = string::internal::NlsValidateLocale(&mut def_lcid, 0);
            assert!(!def_tok.is_null());
            assert_eq!(NlsIsUserDefaultLocale(def_tok.cast()), TRUE);
            assert_eq!(teb::last_error(), 0x5151);

            let mut exact_user = string::GetUserDefaultLCID();
            let exact_tok = string::internal::NlsValidateLocale(&mut exact_user, 0);
            assert_eq!(NlsIsUserDefaultLocale(exact_tok.cast()), TRUE);

            let mut other_lcid = if exact_user == 0x0411 { 0x0407 } else { 0x0411 };
            let other_tok = string::internal::NlsValidateLocale(&mut other_lcid, 0);
            assert!(!other_tok.is_null());
            assert_eq!(NlsIsUserDefaultLocale(other_tok.cast()), FALSE);
            assert_eq!(NlsIsUserDefaultLocale(null()), FALSE);
            assert_eq!(NlsIsUserDefaultLocale(0x1000 as *const c_void), FALSE);
            assert_eq!(teb::last_error(), 0x5151);
        }
    }

    #[test]
    fn nls_write_etw_event_validates_and_writes() {
        unsafe {
            let _: unsafe extern "win64" fn(u64, *const c_void, u32, *const c_void) -> u32 =
                NlsWriteEtwEvent;

            // 16-byte EVENT_DESCRIPTOR (unaligned check).
            let mut desc_raw = [0u8; 18];
            desc_raw[1] = 1; // Id low byte
            desc_raw[5] = 4; // Level = WINEVENT_LEVEL_INFO
            let desc_odd = desc_raw.as_ptr().add(1).cast::<c_void>();

            // 16-byte EVENT_DATA_DESCRIPTOR pointing at a u32 payload.
            let payload: u32 = 1252;
            let mut data_desc = [0u8; 16];
            data_desc[0..8].copy_from_slice(&((&payload as *const u32) as u64).to_le_bytes());
            data_desc[8..12].copy_from_slice(&4u32.to_le_bytes());

            // RegHandle == 0 registers temporary NLS provider, writes, and unregisters.
            assert_eq!(
                NlsWriteEtwEvent(0, desc_odd, 1, data_desc.as_ptr().cast()),
                err::ERROR_SUCCESS
            );
            assert_eq!(NlsWriteEtwEvent(0, desc_odd, 0, null()), err::ERROR_SUCCESS);

            // Explicit RegHandle registered via EtwEventRegister.
            let mut handle: u64 = 0;
            assert_eq!(
                ntdll::EtwEventRegister(&NLS_ETW_PROVIDER_GUID, null(), null_mut(), &mut handle),
                err::ERROR_SUCCESS
            );
            assert_ne!(handle, 0);
            assert_eq!(
                NlsWriteEtwEvent(handle, desc_odd, 1, data_desc.as_ptr().cast()),
                err::ERROR_SUCCESS
            );
            assert_eq!(advapi32::EventUnregister(handle), err::ERROR_SUCCESS);

            // Negative cases: null descriptor, count > 0 with null data, excessive count, invalid handle.
            assert_eq!(
                NlsWriteEtwEvent(0, null(), 0, null()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NlsWriteEtwEvent(0, desc_odd, 1, null()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NlsWriteEtwEvent(0, desc_odd, MAX_ETW_DATA_COUNT + 1, data_desc.as_ptr().cast()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NlsWriteEtwEvent(0xDEAD_BEEF, desc_odd, 0, null()),
                err::ERROR_INVALID_HANDLE
            );
        }
    }
}
