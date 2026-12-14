//! Windows `apphelp.dll` debug-option, AppHelp debug-parameter, and search-path
//! hash-cache diagnostic exports replacing Wine 12 `db/wine12_exports.tsv`
//! stub rows:
//! - `SdbGetShowDebugInfoOption`
//! - `SdbGetShowDebugInfoOptionValue`
//! - `SdbSetApphelpDebugParameters`
//! - `SdbDumpSearchPathPartCaches`
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` + `OMAP_FROM_SRC` symbol resolution, and `llvm-objdump -d`:
//! 1. **Windows Server 2003 SP2 x64 `apphelp.dll` `5.2.3790.3959`**
//!    (MSDL `45D6CBF841000`, SHA-256
//!    `66d12eae5951cfe5e8812fa7f44dd3dd6090a4911ed20b38f887a79c287a542a`, PDB
//!    `7B002929B71D4E8683A80BF0901567362`):
//!    - `SdbGetShowDebugInfoOptionValue` (ord #86, RVA `0x287d0`): loads global
//!      `DWORD` at `RVA 0x383f8` (BSS initial `0`).
//!    - `SdbGetShowDebugInfoOption` (ord #85, RVA `0x287e0`): sets global to
//!      `1`, opens `HKCU\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags`,
//!      queries `ShowDebugInfo`, sets global to `2` iff `Type == REG_DWORD (4)`
//!      and value `!= 0`, logs `SHIM_INFO (2)` `"GetShowDebugInfoOption"` on
//!      open/query/type failures, returns global (`1` or `2`). Real internal
//!      consumers in `apphelp.dll` (`0x12710`, `SdbBuildCompatEnvVariables`
//!      `0x1f88b`) test `== 0` (lazy init) and `== 2` (enabled).
//!    - `SdbSetApphelpDebugParameters` (ord #133, RVA `0x21820`, 5-arg Win64):
//!      updates `APPHELPINFOCONTEXT` (`0xD8` bytes): coerces `bOfflineContent`
//!      to `TRUE` when `bUseHtmlHelp != 0 && bOfflineContent == 0` (logging
//!      `SHIM_WARN`), frees existing `UNICODE_STRING`s at `+0xC8`
//!      (`pszDetailsDatabase`) and `+0xB8` (`pszChmFile`), writes
//!      `bOfflineContent` (`+0xB0`) and `bUseHtmlHelp` (`+0xB4`), and copies
//!      non-null wide paths via `RtlCreateUnicodeString`.
//! 2. **Windows Vista SP2 x86 `apphelp.dll` `6.0.6002.18005`** (MSDL
//!    `49E036F32c000`, SHA-256
//!    `682d5372b533817c810f1dcb1c7ae42c44a786ed114601e56df85fe1c41d5989`, PDB
//!    `106D8ED641E04B8680350C1D3E541ADF2`) and **Windows 7 SP1 x86
//!    `6.1.7601.17514`** (MSDL `4CE7B73E4c000`, SHA-256
//!    `af7abd95bb5467551562f129f03c7ac9d52a021f7e547609f40a80e66932c942`, PDB
//!    `F442BEDCC0F646D3840D29898C5899CB2`):
//!    - Corroborate `_SdbGetShowDebugInfoOption@0`,
//!      `_SdbGetShowDebugInfoOptionValue@0`, `_SdbSetApphelpDebugParameters@20`,
//!      and `_SdbDumpSearchPathPartCaches@4` (Vista RVA `0x21350`, Win7 RVA
//!      `0x33ceb`) calling `_HashDump@4` on both hash tables of a
//!      `SEARCHPATHPART` and printing `"[%4d, %4d] %s.\n"` via `ShimDbgPrint`
//!      at `SHIM_USER (3)` `"HashDump"`.
//! 3. **Windows 10 1507/1809 & Windows 11 24H2 x64 `apphelp.dll`**
//!    (`10.0.10240.17113` `57CF937B78000`, `10.0.17763.292` `107F04298c000`,
//!    `10.0.26100.712` `8F2BC02F0a0000`):
//!    - `SdbSetApphelpDebugParameters` remains live and identical across all
//!      releases (Win10 1507 `0x2cab0`, Win10 1809 `0x30da0`, Win11 24H2
//!      `0x46a00`), consumed by `SdbQueryApphelpInformation` (`+0xD0` details
//!      DB override) and `SdbCloseApphelpInformation` (`+0xB8`/`+0xC8` free).
//!    - Win10 1507 x64 `SdbpCreateSearchPathPartsFromPath` (`0x2f99c`),
//!      `SdbFreeSearchPathParts` (`0x1bd50`), `AslHashCreateEx` (`0x3d390`),
//!      `AslHashAddString` (`0x3d250`), and `AslHashFree` (`0x3d53c`) verify
//!      exact x64 layouts: `SEARCHPATHPART` (`0x30` bytes: `pHashFiles` `+0x10`,
//!      `pHashDirs` `+0x18`), `HASH_TABLE` (`0x10` bytes: `cBuckets: i32`
//!      `+0x00`, `rgBuckets` `+0x08`), `HASH_ENTRY` (`0x18` bytes: `pszKey`
//!      `+0x00`, `pData` `+0x08`, `pNext` `+0x10`).
//!    - `SdbGetShowDebugInfoOption*` and `SdbDumpSearchPathPartCaches` were
//!      later folded to stubs in Win10+.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use super::sdb98::{
    pin_apphelp_info_ctx, OwnedWideHeapBuf, APPHELP_CTX_SIZE, MAX_UNICODE_STRING_WCHARS,
};
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, read_terminated_text};
use crate::ntdll::{vDbgPrintExWithPrefix, STATUS_SUCCESS};
use crate::process::get_env;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{BOOL, FALSE, HANDLE, LPCWSTR, TRUE};

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_DWORD: u32 = 4;

const APPCOMPAT_FLAGS_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags";
const SHOW_DEBUG_INFO_VALUE: &str = "ShowDebugInfo";

const SHOW_DEBUG_INFO_UNINITIALIZED: u32 = 0;
const SHOW_DEBUG_INFO_DISABLED: u32 = 1;
const SHOW_DEBUG_INFO_ENABLED: u32 = 2;

const SHIM_ERR: u32 = 0;
const SHIM_WARN: u32 = 1;
const SHIM_INFO: u32 = 2;
const SHIM_USER: u32 = 3;

/// Win64 `SEARCHPATHPART`, `HASH_TABLE`, and `HASH_ENTRY` sizes and offsets
/// verified from Win10 1507 x64 `SdbpCreateSearchPathPartsFromPath` (`0x2f99c`),
/// `SdbFreeSearchPathParts` (`0x1bd50`), `AslHashCreateEx` (`0x3d390`),
/// `AslHashAddString` (`0x3d250`), and `AslHashFree` (`0x3d53c`).
const SEARCHPATHPART_SIZE: usize = 0x30;
const SEARCHPATHPART_OFF_HASH_FILES: usize = 0x10;
const SEARCHPATHPART_OFF_HASH_DIRS: usize = 0x18;

const HASH_TABLE_SIZE: usize = 0x10;
const HASH_TABLE_OFF_BUCKETS_COUNT: usize = 0x00;
const HASH_TABLE_OFF_BUCKETS_PTR: usize = 0x08;

const HASH_ENTRY_SIZE: usize = 0x18;
const HASH_ENTRY_OFF_KEY: usize = 0x00;
const HASH_ENTRY_OFF_NEXT: usize = 0x10;

/// Strict traversal bounds for `SdbDumpSearchPathPartCaches`.
/// `MAX_HASH_BUCKETS` accommodates both `0x101` (257, directory cache) and
/// `0x1FD3` (8147, default `HashCreate`) while rejecting corrupt/hostile counts.
const MAX_HASH_BUCKETS: usize = 16_384;
const MAX_HASH_ENTRIES_PER_TABLE: usize = 4_096;
const MAX_HASH_KEY_WCHARS: usize = 512;

/// Process-local cached result of `SdbGetShowDebugInfoOption` (`0` = never
/// queried, `1` = disabled/absent, `2` = enabled via `REG_DWORD != 0`).
static SHOW_DEBUG_INFO_OPTION: AtomicU32 = AtomicU32::new(SHOW_DEBUG_INFO_UNINITIALIZED);

fn with_preserved_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    let result = f();
    if let Some(err) = saved {
        teb::set_last_error(err);
    }
    result
}

fn current_shim_debug_level() -> u32 {
    let Some(raw) = get_env("SHIM_DEBUG_LEVEL") else {
        return SHIM_ERR;
    };
    let trimmed = raw.trim_ascii();
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    digits.parse::<u32>().unwrap_or(SHIM_ERR)
}

unsafe fn emit_shim_log(level: u32, func: &str, message: &str) -> bool {
    if level > current_shim_debug_level() {
        return false;
    }
    let tag = match level {
        SHIM_ERR => "Err ",
        SHIM_WARN => "Warn",
        SHIM_INFO => "Info",
        _ => "User",
    };
    let prefix = format!("[{tag}][{func:<20}] \0");
    let mut body = Vec::with_capacity(message.len() + 1);
    for b in message.bytes() {
        body.push(if b == 0 { b' ' } else { b });
    }
    body.push(0);
    let slots = [body.as_ptr() as u64];
    vDbgPrintExWithPrefix(
        prefix.as_ptr(),
        0,
        0,
        b"%s\0".as_ptr(),
        slots.as_ptr().cast::<u8>(),
    ) == STATUS_SUCCESS
}

unsafe fn read_wide_units_opt(src: LPCWSTR) -> Option<Option<Vec<u16>>> {
    if src.is_null() {
        return Some(None);
    }
    let Ok(raw_bytes) = read_terminated_bytes::<2>(src as usize, MAX_UNICODE_STRING_WCHARS + 1)
    else {
        return None;
    };
    let mut units = Vec::new();
    units.try_reserve_exact(raw_bytes.len() / 2).ok()?;
    for pair in raw_bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    Some(Some(units))
}

unsafe fn set_apphelp_debug_parameters_with_log(
    h_apphelp_info_context: HANDLE,
    psz_details_database: LPCWSTR,
    b_offline_content: BOOL,
    b_use_html_help: BOOL,
    psz_chm_file: LPCWSTR,
    log_fn: &mut impl FnMut(u32, &str, &str),
) -> BOOL {
    with_preserved_last_error(|| {
        let Some(ctx) = pin_apphelp_info_ctx(h_apphelp_info_context) else {
            return FALSE;
        };
        if inaccessible(ctx.addr(), APPHELP_CTX_SIZE, true).is_some() {
            return FALSE;
        }

        // Snapshot and validate both inputs before mutating state or freeing
        // previous buffers so self-aliasing inputs and invalid pages cannot
        // cause use-after-free or corrupt existing debug settings.
        let Some(details_units) = read_wide_units_opt(psz_details_database) else {
            log_fn(
                SHIM_WARN,
                "SdbSetApphelpDebugParameters",
                "Failed to create unicode string for details database\n",
            );
            return FALSE;
        };
        let Some(chm_units) = read_wide_units_opt(psz_chm_file) else {
            log_fn(
                SHIM_WARN,
                "SdbSetApphelpDebugParameters",
                "Failed to create unicode string for CHM file\n",
            );
            return FALSE;
        };

        let mut offline = b_offline_content;
        if b_use_html_help != 0 && offline == 0 {
            log_fn(
                SHIM_WARN,
                "SdbSetApphelpDebugParameters",
                "Inconsistent parameters: when using html help -- offline content flag should also be set\n",
            );
            offline = TRUE;
        }

        let new_details = match details_units {
            Some(units) => match OwnedWideHeapBuf::from_units(units) {
                Some(buf) => Some(buf),
                None => {
                    log_fn(
                        SHIM_WARN,
                        "SdbSetApphelpDebugParameters",
                        "Failed to create unicode string for details database\n",
                    );
                    return FALSE;
                }
            },
            None => None,
        };
        let new_chm = match chm_units {
            Some(units) => match OwnedWideHeapBuf::from_units(units) {
                Some(buf) => Some(buf),
                None => {
                    log_fn(
                        SHIM_WARN,
                        "SdbSetApphelpDebugParameters",
                        "Failed to create unicode string for CHM file\n",
                    );
                    return FALSE;
                }
            },
            None => None,
        };

        if ctx.apply_debug_parameters(offline, b_use_html_help, new_chm, new_details) {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe fn collect_hash_table(
    table_idx: usize,
    table_addr: usize,
    out: &mut Vec<(usize, usize, usize, String)>,
) {
    if table_addr == 0 || inaccessible(table_addr, HASH_TABLE_SIZE, false).is_some() {
        return;
    }
    let c_buckets = ptr::read_unaligned((table_addr + HASH_TABLE_OFF_BUCKETS_COUNT) as *const i32);
    let rg_buckets = ptr::read_unaligned((table_addr + HASH_TABLE_OFF_BUCKETS_PTR) as *const usize);
    if c_buckets <= 0 || rg_buckets == 0 || (c_buckets as usize) > MAX_HASH_BUCKETS {
        return;
    }
    let bucket_count = c_buckets as usize;
    let Some(table_bytes) = bucket_count.checked_mul(std::mem::size_of::<usize>()) else {
        return;
    };
    if inaccessible(rg_buckets, table_bytes, false).is_some() {
        return;
    }

    let mut visited = HashSet::new();
    let mut emitted = 0usize;

    for bucket in 0..bucket_count {
        if emitted >= MAX_HASH_ENTRIES_PER_TABLE {
            break;
        }
        let Some(slot_addr) = rg_buckets.checked_add(bucket * std::mem::size_of::<usize>()) else {
            break;
        };
        let mut entry = ptr::read_unaligned(slot_addr as *const usize);
        let mut chain = 0usize;

        while entry != 0 && emitted < MAX_HASH_ENTRIES_PER_TABLE {
            if !visited.insert(entry) {
                break;
            }
            if inaccessible(entry, HASH_ENTRY_SIZE, false).is_some() {
                break;
            }
            let key_ptr = ptr::read_unaligned((entry + HASH_ENTRY_OFF_KEY) as *const usize);
            let next_ptr = ptr::read_unaligned((entry + HASH_ENTRY_OFF_NEXT) as *const usize);

            let key = if key_ptr == 0 {
                String::from("(null)")
            } else {
                match read_terminated_text(key_ptr, true, MAX_HASH_KEY_WCHARS) {
                    Ok(text) => text,
                    Err(_) => String::from("<unreadable>"),
                }
            };
            out.push((table_idx, bucket, chain, key));
            emitted += 1;
            chain += 1;
            entry = next_ptr;
        }
    }
}

unsafe fn collect_search_path_part_entries(
    p_part: *const c_void,
) -> Vec<(usize, usize, usize, String)> {
    let mut out = Vec::new();
    if p_part.is_null() {
        return out;
    }
    let base = p_part as usize;
    if inaccessible(base, SEARCHPATHPART_SIZE, false).is_some() {
        return out;
    }
    let hash_files = ptr::read_unaligned((base + SEARCHPATHPART_OFF_HASH_FILES) as *const usize);
    let hash_dirs = ptr::read_unaligned((base + SEARCHPATHPART_OFF_HASH_DIRS) as *const usize);
    collect_hash_table(0, hash_files, &mut out);
    collect_hash_table(1, hash_dirs, &mut out);
    out
}

unsafe fn dump_search_path_part_caches_with_sink(
    p_part: *const c_void,
    sink: &mut impl FnMut(usize, usize, usize, &str),
) {
    // Snapshot all entries before invoking any logging callback so callback
    // mutations or unmaps of guest memory cannot fault traversal.
    let entries = collect_search_path_part_entries(p_part);
    for (table_idx, bucket, chain, key) in entries {
        sink(table_idx, bucket, chain, &key);
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

/// Queries `HKCU\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags`
/// (`ShowDebugInfo`, `REG_DWORD`) in the virtual guest registry, caches the
/// option (`1` = disabled/absent, `2` = enabled), and returns it.
///
/// Matches Windows Server 2003 SP2 x64 (`0x287e0`), Vista SP2 (`0x0a086`),
/// and Windows 7 SP1 (`0x0bf5a`). Preserves guest `LastError`.
pub unsafe extern "win64" fn SdbGetShowDebugInfoOption() -> u32 {
    with_preserved_last_error(|| {
        let subkey_w = to_wide_z(APPCOMPAT_FLAGS_SUBKEY);
        let mut hkey: HANDLE = ptr::null_mut();
        let open_err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if open_err != ERROR_SUCCESS || hkey.is_null() {
            SHOW_DEBUG_INFO_OPTION.store(SHOW_DEBUG_INFO_DISABLED, Ordering::Release);
            let _ = emit_shim_log(
                SHIM_INFO,
                "GetShowDebugInfoOption",
                &format!(
                    "Failed to open Key HKCU\\{APPCOMPAT_FLAGS_SUBKEY} Status 0x{open_err:x}\n"
                ),
            );
            return SHOW_DEBUG_INFO_DISABLED;
        }

        let value_w = to_wide_z(SHOW_DEBUG_INFO_VALUE);
        let mut ty = 0u32;
        let mut buf = [0u8; 256];
        let mut len = buf.len() as u32;
        let query_err = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        );
        let _ = RegCloseKey(hkey);

        let enabled = query_err == ERROR_SUCCESS
            && ty == REG_DWORD
            && len >= 4
            && u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) != 0;
        let next = if enabled {
            SHOW_DEBUG_INFO_ENABLED
        } else {
            SHOW_DEBUG_INFO_DISABLED
        };
        SHOW_DEBUG_INFO_OPTION.store(next, Ordering::Release);

        if query_err != ERROR_SUCCESS {
            let _ = emit_shim_log(
                SHIM_INFO,
                "GetShowDebugInfoOption",
                &format!(
                    "Failed to read value info for value {SHOW_DEBUG_INFO_VALUE} for key HKCU\\{APPCOMPAT_FLAGS_SUBKEY} Status 0x{query_err:x}\n"
                ),
            );
        } else if ty != REG_DWORD {
            let _ = emit_shim_log(
                SHIM_INFO,
                "GetShowDebugInfoOption",
                &format!(
                    "Unexpected value type 0x{ty:x} for value {SHOW_DEBUG_INFO_VALUE} under key HKCU\\{APPCOMPAT_FLAGS_SUBKEY}\n"
                ),
            );
        }

        next
    })
}

/// Returns the cached `ShowDebugInfo` option value (`0` before
/// `SdbGetShowDebugInfoOption` has run, `1` when disabled, `2` when enabled).
///
/// Matches Windows Server 2003 SP2 x64 (`0x287d0`), Vista SP2 (`0x0a07b`),
/// and Windows 7 SP1 (`0x0d581`).
pub unsafe extern "win64" fn SdbGetShowDebugInfoOptionValue() -> u32 {
    SHOW_DEBUG_INFO_OPTION.load(Ordering::Acquire)
}

/// Configures AppHelp debug overrides on a live `APPHELPINFOCONTEXT` handle
/// opened by `SdbOpenApphelpInformation` or `SdbOpenApphelpInformationByID`:
/// - `+0xB0`: `bOfflineContent` (`BOOL`, coerced to `TRUE` when `bUseHtmlHelp != 0 && bOfflineContent == 0`)
/// - `+0xB4`: `bUseHtmlHelp` (`BOOL`)
/// - `+0xB8`: `pszChmFile` (`UNICODE_STRING`, privately tracked and freed on replace/close)
/// - `+0xC8`: `pszDetailsDatabase` (`UNICODE_STRING`, privately tracked and freed on replace/close)
///
/// Matches Server 2003 SP2 x64 (`0x21820`), Win10 1507 (`0x2cab0`), Win10 1809
/// (`0x30da0`), and Win11 24H2 (`0x46a00`). Preserves guest `LastError`.
pub unsafe extern "win64" fn SdbSetApphelpDebugParameters(
    h_apphelp_info_context: HANDLE,
    psz_details_database: LPCWSTR,
    b_offline_content: BOOL,
    b_use_html_help: BOOL,
    psz_chm_file: LPCWSTR,
) -> BOOL {
    set_apphelp_debug_parameters_with_log(
        h_apphelp_info_context,
        psz_details_database,
        b_offline_content,
        b_use_html_help,
        psz_chm_file,
        &mut |level, func, msg| {
            let _ = emit_shim_log(level, func, msg);
        },
    )
}

/// Dumps both search-path part hash tables (`pHashFiles` at `+0x10` and
/// `pHashDirs` at `+0x18`) of a corroborated caller-owned Win64
/// `SEARCHPATHPART` (`0x30` bytes) via `vDbgPrintExWithPrefix` (`SHIM_USER = 3`,
/// `"HashDump"`, `"[%4d, %4d] %s.\n"`).
///
/// Matches Windows Vista SP2 (`0x21350`) / Windows 7 SP1 (`0x33ceb`)
/// `_SdbDumpSearchPathPartCaches@4` + `_HashDump@4` with x64 layouts verified
/// from Windows 10 1507 x64 (`0x2f99c`, `0x1bd50`, `0x3d390`, `0x3d53c`).
/// Snapshots entries before logging, strictly bounded with cycle detection,
/// and preserves guest `LastError`.
pub unsafe extern "win64" fn SdbDumpSearchPathPartCaches(p_part: *const c_void) {
    with_preserved_last_error(|| {
        if SHIM_USER > current_shim_debug_level() {
            return;
        }
        dump_search_path_part_caches_with_sink(p_part, &mut |_table, bucket, chain, key| {
            let _ = emit_shim_log(
                SHIM_USER,
                "HashDump",
                &format!("[{bucket:4}, {chain:4}] {key}.\n"),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::com::{guid, Guid};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::misc::apphelp::{
        SdbCloseApphelpInformation, SdbOpenApphelpInformation, SdbQueryApphelpInformation,
        SdbRegisterDatabase, SdbUnregisterDatabase, SDB_HEADER_SIZE, TAG_APPHELP,
        TAG_APPHELP_CONTACT, TAG_APPHELP_DETAILS, TAG_APPHELP_TITLE, TAG_APP_NAME, TAG_DATABASE,
        TAG_DATABASE_ID, TAG_EXE, TAG_EXE_ID, TAG_FLAGS, TAG_HTMLHELPID, TAG_INDEX, TAG_INDEXES,
        TAG_INDEX_BITS, TAG_INDEX_KEY, TAG_INDEX_TAG, TAG_LINK, TAG_LINK_TEXT, TAG_LINK_URL,
        TAG_NAME, TAG_PROBLEMSEVERITY, TAG_STRINGTABLE, TAG_STRINGTABLE_ITEM, TAG_VENDOR,
    };
    use crate::ntdll::UNICODE_STRING;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;

    const APPHELP_CTX_OFF_OFFLINE_CONTENT: usize = 0xB0;
    const APPHELP_CTX_OFF_USE_HTML_HELP: usize = 0xB4;
    const APPHELP_CTX_OFF_CHM_FILE: usize = 0xB8;
    const APPHELP_CTX_OFF_DETAILS_DB: usize = 0xC8;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    struct ShowDebugStateGuard {
        prev_cached: u32,
        prev_env: Option<String>,
        prev_reg: Option<(u32, Vec<u8>)>,
    }

    impl ShowDebugStateGuard {
        unsafe fn capture() -> Self {
            let prev_cached = SHOW_DEBUG_INFO_OPTION.load(Ordering::Acquire);
            let prev_env = get_env("SHIM_DEBUG_LEVEL");
            let mut prev_reg = None;
            let subkey_w = to_wide_z(APPCOMPAT_FLAGS_SUBKEY);
            let mut hkey: HANDLE = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            ) == ERROR_SUCCESS
                && !hkey.is_null()
            {
                let value_w = to_wide_z(SHOW_DEBUG_INFO_VALUE);
                let mut ty = 0u32;
                let mut buf = [0u8; 256];
                let mut len = buf.len() as u32;
                if RegQueryValueExW(
                    hkey,
                    value_w.as_ptr(),
                    ptr::null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len,
                ) == ERROR_SUCCESS
                {
                    prev_reg = Some((ty, buf[..len as usize].to_vec()));
                }
                let _ = RegCloseKey(hkey);
            }
            Self {
                prev_cached,
                prev_env,
                prev_reg,
            }
        }

        unsafe fn set_env(&self, val: Option<&str>) {
            let k = to_wide_z("SHIM_DEBUG_LEVEL");
            match val {
                Some(v) => {
                    let w = to_wide_z(v);
                    assert_eq!(SetEnvironmentVariableW(k.as_ptr(), w.as_ptr()), TRUE);
                }
                None => {
                    let _ = SetEnvironmentVariableW(k.as_ptr(), ptr::null());
                }
            }
        }

        unsafe fn set_reg_value(&self, ty: u32, bytes: &[u8]) {
            let subkey_w = to_wide_z(APPCOMPAT_FLAGS_SUBKEY);
            let mut hkey: HANDLE = ptr::null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let value_w = to_wide_z(SHOW_DEBUG_INFO_VALUE);
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    value_w.as_ptr(),
                    0,
                    ty,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
            let _ = RegCloseKey(hkey);
        }

        unsafe fn delete_reg_value(&self) {
            let subkey_w = to_wide_z(APPCOMPAT_FLAGS_SUBKEY);
            let mut hkey: HANDLE = ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &mut hkey,
            ) == ERROR_SUCCESS
                && !hkey.is_null()
            {
                let value_w = to_wide_z(SHOW_DEBUG_INFO_VALUE);
                let _ = RegDeleteValueW(hkey, value_w.as_ptr());
                let _ = RegCloseKey(hkey);
            }
        }
    }

    impl Drop for ShowDebugStateGuard {
        fn drop(&mut self) {
            unsafe {
                SHOW_DEBUG_INFO_OPTION.store(self.prev_cached, Ordering::Release);
                self.set_env(self.prev_env.as_deref());
                match &self.prev_reg {
                    Some((ty, data)) => self.set_reg_value(*ty, data),
                    None => self.delete_reg_value(),
                }
            }
        }
    }

    fn guid_bytes(g: Guid) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&g.d1.to_le_bytes());
        out[4..6].copy_from_slice(&g.d2.to_le_bytes());
        out[6..8].copy_from_slice(&g.d3.to_le_bytes());
        out[8..16].copy_from_slice(&g.d4);
        out
    }

    fn guid_xor(g: Guid) -> u64 {
        let b = guid_bytes(g);
        u64::from_le_bytes(b[0..8].try_into().unwrap())
            ^ u64::from_le_bytes(b[8..16].try_into().unwrap())
    }

    fn build_test_sdb(
        db_guid: Guid,
        exe_guid: Guid,
        html_help_id: u32,
        title: &str,
        link_url: &str,
    ) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut add_str = |s: &str| -> u32 {
            let rel = (strings.len() + 6) as u32;
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            strings.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            strings.extend_from_slice(&((units.len() * 2) as u32).to_le_bytes());
            for u in units {
                strings.extend_from_slice(&u.to_le_bytes());
            }
            rel
        };
        let w_list = |out: &mut Vec<u8>, tag: u16, body: &[u8]| -> u32 {
            let off = out.len() as u32;
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(body);
            off
        };
        let w_dw = |out: &mut Vec<u8>, tag: u16, val: u32| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
        };
        let w_wd = |out: &mut Vec<u8>, tag: u16, val: u16| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
        };
        let w_bin = |out: &mut Vec<u8>, tag: u16, data: &[u8]| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        };

        let s_db = add_str("Shim182TestDB");
        let s_exe = add_str("shim182.exe");
        let s_app = add_str("Shim182 App");
        let s_vendor = add_str("Shim182 Labs");
        let s_url = add_str(link_url);
        let s_link_text = add_str("Shim182 Link");
        let s_title = add_str(title);
        let s_details = add_str("Shim182 Details");
        let s_contact = add_str("shim182@example.invalid");

        let mut exe_ah = Vec::new();
        w_dw(&mut exe_ah, TAG_HTMLHELPID, html_help_id);
        w_dw(&mut exe_ah, TAG_PROBLEMSEVERITY, 3);
        w_dw(&mut exe_ah, TAG_FLAGS, 0x11);

        let mut exe_body = Vec::new();
        w_dw(&mut exe_body, TAG_NAME, s_exe);
        w_dw(&mut exe_body, TAG_APP_NAME, s_app);
        w_dw(&mut exe_body, TAG_VENDOR, s_vendor);
        w_bin(&mut exe_body, TAG_EXE_ID, &guid_bytes(exe_guid));
        w_list(&mut exe_body, TAG_APPHELP, &exe_ah);

        let mut link_body = Vec::new();
        w_dw(&mut link_body, TAG_LINK_URL, s_url);
        w_dw(&mut link_body, TAG_LINK_TEXT, s_link_text);

        let mut det_ah = Vec::new();
        w_dw(&mut det_ah, TAG_HTMLHELPID, html_help_id);
        w_dw(&mut det_ah, TAG_PROBLEMSEVERITY, 3);
        w_dw(&mut det_ah, TAG_FLAGS, 0x11);
        w_list(&mut det_ah, TAG_LINK, &link_body);
        w_dw(&mut det_ah, TAG_APPHELP_TITLE, s_title);
        w_dw(&mut det_ah, TAG_APPHELP_DETAILS, s_details);
        w_dw(&mut det_ah, TAG_APPHELP_CONTACT, s_contact);

        let mut db_body = Vec::new();
        w_dw(&mut db_body, TAG_NAME, s_db);
        w_bin(&mut db_body, TAG_DATABASE_ID, &guid_bytes(db_guid));
        let exe_rel = w_list(&mut db_body, TAG_EXE, &exe_body);
        let det_rel = w_list(&mut db_body, TAG_APPHELP, &det_ah);

        let make_idx = |exe_off: u32, det_off: u32| -> Vec<u8> {
            let mut idx_exe = Vec::new();
            w_wd(&mut idx_exe, TAG_INDEX_TAG, TAG_EXE);
            w_wd(&mut idx_exe, TAG_INDEX_KEY, TAG_EXE_ID);
            let mut bits_exe = Vec::new();
            bits_exe.extend_from_slice(&guid_xor(exe_guid).to_le_bytes());
            bits_exe.extend_from_slice(&exe_off.to_le_bytes());
            w_bin(&mut idx_exe, TAG_INDEX_BITS, &bits_exe);

            let mut idx_ah = Vec::new();
            w_wd(&mut idx_ah, TAG_INDEX_TAG, TAG_APPHELP);
            w_wd(&mut idx_ah, TAG_INDEX_KEY, TAG_HTMLHELPID);
            let mut bits_ah = Vec::new();
            bits_ah.extend_from_slice(&(html_help_id as u64).to_le_bytes());
            bits_ah.extend_from_slice(&det_off.to_le_bytes());
            w_bin(&mut idx_ah, TAG_INDEX_BITS, &bits_ah);

            let mut all = Vec::new();
            w_list(&mut all, TAG_INDEX, &idx_exe);
            w_list(&mut all, TAG_INDEX, &idx_ah);
            let mut wrap = Vec::new();
            w_list(&mut wrap, TAG_INDEXES, &all);
            wrap
        };

        let dummy = make_idx(0, 0);
        let db_start = (SDB_HEADER_SIZE + dummy.len() + 6) as u32;
        let idx = make_idx(db_start + exe_rel, db_start + det_rel);

        let mut out = Vec::new();
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(b"sdbf");
        out.extend_from_slice(&idx);
        w_list(&mut out, TAG_DATABASE, &db_body);
        w_list(&mut out, TAG_STRINGTABLE, &strings);
        out
    }

    unsafe fn read_us_string(us: &UNICODE_STRING) -> String {
        assert!(!us.buf.is_null());
        assert_eq!(us.len % 2, 0);
        assert!(us.max >= us.len + 2);
        let units = (us.len / 2) as usize;
        let mut v = Vec::with_capacity(units);
        for i in 0..units {
            v.push(ptr::read_unaligned(us.buf.add(i)));
        }
        assert_eq!(ptr::read_unaligned(us.buf.add(units)), 0);
        String::from_utf16_lossy(&v)
    }

    unsafe fn query_wide(ctx: HANDLE, cls: i32) -> String {
        let req = SdbQueryApphelpInformation(ctx, cls, ptr::null_mut(), 0);
        assert!(req >= 2 && req % 2 == 0);
        let mut buf = vec![0u8; req as usize];
        assert_eq!(
            SdbQueryApphelpInformation(ctx, cls, buf.as_mut_ptr().cast(), req),
            req
        );
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(*units.last().unwrap(), 0);
        String::from_utf16_lossy(&units[..units.len() - 1])
    }

    #[test]
    fn show_debug_info_option_tracks_virtual_registry_and_preserves_last_error() {
        unsafe {
            let guard = ShowDebugStateGuard::capture();
            guard.set_env(Some("2"));
            guard.delete_reg_value();
            SHOW_DEBUG_INFO_OPTION.store(SHOW_DEBUG_INFO_UNINITIALIZED, Ordering::Release);

            let saved_err = teb::last_error();
            teb::set_last_error(0x3141_5926);

            // Uninitialized state is 0 before SdbGetShowDebugInfoOption runs.
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 0);
            assert_eq!(teb::last_error(), 0x3141_5926);

            // Missing value -> 1 (disabled), cached in SdbGetShowDebugInfoOptionValue.
            assert_eq!(SdbGetShowDebugInfoOption(), 1);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 1);
            assert_eq!(teb::last_error(), 0x3141_5926);

            // REG_DWORD = 1 -> 2 (enabled).
            guard.set_reg_value(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(SdbGetShowDebugInfoOption(), 2);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 2);

            // Any non-zero REG_DWORD -> 2 (enabled).
            guard.set_reg_value(REG_DWORD, &0x0000_0009u32.to_le_bytes());
            assert_eq!(SdbGetShowDebugInfoOption(), 2);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 2);

            // REG_DWORD = 0 -> resets back to 1 (disabled).
            guard.set_reg_value(REG_DWORD, &0u32.to_le_bytes());
            assert_eq!(SdbGetShowDebugInfoOption(), 1);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 1);

            // Negative type checks: REG_SZ and REG_BINARY must not enable debug info.
            let sz = to_wide_z("1");
            let sz_bytes: Vec<u8> = sz.iter().flat_map(|u| u.to_le_bytes()).collect();
            guard.set_reg_value(REG_SZ, &sz_bytes);
            assert_eq!(SdbGetShowDebugInfoOption(), 1);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 1);

            guard.set_reg_value(REG_BINARY, &[1, 0, 0, 0]);
            assert_eq!(SdbGetShowDebugInfoOption(), 1);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 1);

            // Short REG_DWORD (< 4 bytes) must not enable debug info.
            guard.set_reg_value(REG_DWORD, &[1, 0]);
            assert_eq!(SdbGetShowDebugInfoOption(), 1);
            assert_eq!(SdbGetShowDebugInfoOptionValue(), 1);

            assert_eq!(teb::last_error(), 0x3141_5926);
            teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn set_apphelp_debug_parameters_binds_live_ctx_honors_consumers_callbacks_and_pages() {
        let dir =
            std::env::temp_dir().join(format!("apphelp_shim182_dbg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\shim182-dbg", &dir);

        unsafe {
            let guard = ShowDebugStateGuard::capture();
            guard.set_env(Some("1"));

            let saved_err = teb::last_error();
            teb::set_last_error(0x2718_2818);

            // Negative: NULL, unmapped, forged stack buffer, and forged heap buffer must fail
            // cleanly without touching caller memory.
            assert_eq!(
                SdbSetApphelpDebugParameters(ptr::null_mut(), ptr::null(), FALSE, FALSE, ptr::null()),
                FALSE
            );
            assert_eq!(
                SdbSetApphelpDebugParameters(0x1000usize as HANDLE, ptr::null(), FALSE, FALSE, ptr::null()),
                FALSE
            );
            let mut fake_stack = [0x5Au8; APPHELP_CTX_SIZE];
            assert_eq!(
                SdbSetApphelpDebugParameters(
                    fake_stack.as_mut_ptr().cast(),
                    ptr::null(),
                    TRUE,
                    TRUE,
                    ptr::null(),
                ),
                FALSE
            );
            assert!(fake_stack.iter().all(|&b| b == 0x5A));

            let fake_heap = HeapAlloc(GetProcessHeap(), 0, APPHELP_CTX_SIZE);
            assert!(!fake_heap.is_null());
            ptr::write_bytes(fake_heap.cast::<u8>(), 0x6B, APPHELP_CTX_SIZE);
            assert_eq!(
                SdbSetApphelpDebugParameters(fake_heap, ptr::null(), TRUE, FALSE, ptr::null()),
                FALSE
            );
            assert!(std::slice::from_raw_parts(fake_heap.cast::<u8>(), APPHELP_CTX_SIZE)
                .iter()
                .all(|&b| b == 0x6B));
            assert_eq!(HeapFree(GetProcessHeap(), 0, fake_heap), TRUE);

            // Create and register a real primary SDB plus an override details SDB.
            let db_guid = guid("18200001-1234-5678-9abc-def012345678");
            let exe_guid = guid("18200002-aaaa-bbbb-cccc-ddddeeeeffff");
            std::fs::write(
                dir.join("primary.sdb"),
                build_test_sdb(
                    db_guid,
                    exe_guid,
                    777,
                    "Primary 182 Title",
                    "https://example.invalid/p182",
                ),
            )
            .unwrap();
            std::fs::write(
                dir.join("override.sdb"),
                build_test_sdb(
                    guid("18200003-1234-5678-9abc-def012345678"),
                    exe_guid,
                    777,
                    "Override 182 Title",
                    "https://example.invalid/o182",
                ),
            )
            .unwrap();

            let primary_w = to_wide_z(r"Q:\shim182-dbg\primary.sdb");
            let override_w = to_wide_z(r"Q:\shim182-dbg\override.sdb");
            let chm_w = to_wide_z(r"C:\Debug\shim182.chm");
            assert_eq!(SdbRegisterDatabase(primary_w.as_ptr(), 0), TRUE);

            let ctx = SdbOpenApphelpInformation(&db_guid, &exe_guid);
            assert!(!ctx.is_null());

            // Unaligned wide inputs on a live APPHELPINFOCONTEXT update fields and real consumers.
            let mut details_unaligned = vec![0xCCu8; override_w.len() * 2 + 2];
            for (i, u) in override_w.iter().enumerate() {
                details_unaligned[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut chm_unaligned = vec![0xDDu8; chm_w.len() * 2 + 2];
            for (i, u) in chm_w.iter().enumerate() {
                chm_unaligned[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }

            assert_eq!(
                SdbSetApphelpDebugParameters(
                    ctx,
                    details_unaligned.as_ptr().add(1).cast::<u16>(),
                    FALSE,
                    FALSE,
                    chm_unaligned.as_ptr().add(1).cast::<u16>(),
                ),
                TRUE
            );
            assert_eq!(
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_OFFLINE_CONTENT) as *const u32),
                0
            );
            assert_eq!(
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_USE_HTML_HELP) as *const u32),
                0
            );
            let us_chm =
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_CHM_FILE) as *const UNICODE_STRING);
            let us_det =
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_DETAILS_DB) as *const UNICODE_STRING);
            assert_eq!(read_us_string(&us_chm), r"C:\Debug\shim182.chm");
            assert_eq!(read_us_string(&us_det), r"Q:\shim182-dbg\override.sdb");
            assert_eq!(query_wide(ctx, 8), "Override 182 Title");
            assert!(query_wide(ctx, 11).contains("shim182.chm%3A%3A/idh_w2_777.htm"));

            // Self-aliasing: passing existing owned UNICODE_STRING buffers back in succeeds.
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, us_det.buf, FALSE, TRUE, us_chm.buf),
                TRUE
            );
            assert_eq!(
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_OFFLINE_CONTENT) as *const u32),
                1
            );
            assert_eq!(
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_USE_HTML_HELP) as *const u32),
                1
            );
            assert_eq!(query_wide(ctx, 11), r"C:\Debug\shim182.chm::/idh_w2_777.htm");

            // Negative: unmapped / straddling PAGE_NOACCESS / oversized inputs fail without
            // destroying previously configured valid debug parameters.
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, 0x1000usize as LPCWSTR, FALSE, FALSE, ptr::null()),
                FALSE
            );
            assert_eq!(
                SdbSetApphelpDebugParameters(
                    ctx,
                    override_w.as_ptr(),
                    TRUE,
                    TRUE,
                    0x1000usize as LPCWSTR,
                ),
                FALSE
            );
            let mut oversized = vec![b'A' as u16; MAX_UNICODE_STRING_WCHARS + 2];
            oversized[MAX_UNICODE_STRING_WCHARS + 1] = 0;
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, oversized.as_ptr(), FALSE, FALSE, ptr::null()),
                FALSE
            );

            let pages = VirtualAlloc(
                ptr::null_mut(),
                0x8000,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            // Unterminated UTF-16 string straddling into PAGE_NOACCESS fails safely.
            for i in 0..4 {
                ptr::write_unaligned(pages.add(0x4000 - 8 + i * 2).cast::<u16>(), b'Z' as u16);
            }
            assert_eq!(
                SdbSetApphelpDebugParameters(
                    ctx,
                    pages.add(0x4000 - 8).cast::<u16>(),
                    FALSE,
                    FALSE,
                    ptr::null(),
                ),
                FALSE
            );
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            // Previous valid settings remained intact after all rejected calls.
            let us_still =
                ptr::read_unaligned((ctx as usize + APPHELP_CTX_OFF_DETAILS_DB) as *const UNICODE_STRING);
            assert_eq!(read_us_string(&us_still), r"Q:\shim182-dbg\override.sdb");

            // Mutable pointer forgery: overwriting +0xB8/+0xC8 with a live HeapAlloc sentinel
            // must never free the forged pointer when replacing or closing.
            let sentinel = HeapAlloc(GetProcessHeap(), 0, 32);
            assert!(!sentinel.is_null());
            let forged = || UNICODE_STRING {
                len: 8,
                max: 10,
                buf: sentinel.cast::<u16>(),
            };
            ptr::write_unaligned((ctx as usize + APPHELP_CTX_OFF_CHM_FILE) as *mut UNICODE_STRING, forged());
            ptr::write_unaligned((ctx as usize + APPHELP_CTX_OFF_DETAILS_DB) as *mut UNICODE_STRING, forged());

            // Re-entrant callback closing ctx mid-call: pinned Arc prevents UAF/leak/double-free.
            let mut warn_seen = false;
            assert_eq!(
                set_apphelp_debug_parameters_with_log(
                    ctx,
                    override_w.as_ptr(),
                    FALSE,
                    TRUE,
                    chm_w.as_ptr(),
                    &mut |lvl, _func, _msg| {
                        if lvl == SHIM_WARN {
                            warn_seen = true;
                            assert_eq!(SdbCloseApphelpInformation(ctx), TRUE);
                        }
                    },
                ),
                FALSE
            );
            assert!(warn_seen);

            // Closed context rejects subsequent debug updates and double-close; forged sentinel is intact.
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx, ptr::null(), FALSE, FALSE, ptr::null()),
                FALSE
            );
            assert_eq!(SdbCloseApphelpInformation(ctx), FALSE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, sentinel), TRUE);

            // Open a second live context to verify empty string and clean close teardown.
            let ctx2 = SdbOpenApphelpInformation(&db_guid, &exe_guid);
            assert!(!ctx2.is_null());
            let empty_w = to_wide_z("");
            teb::set_last_error(0x2718_2818);
            assert_eq!(
                SdbSetApphelpDebugParameters(ctx2, empty_w.as_ptr(), TRUE, FALSE, ptr::null()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2718_2818);
            let us_empty =
                ptr::read_unaligned((ctx2 as usize + APPHELP_CTX_OFF_DETAILS_DB) as *const UNICODE_STRING);
            assert_eq!(us_empty.len, 0);
            assert_eq!(us_empty.max, 2);
            assert_eq!(read_us_string(&us_empty), "");
            assert_eq!(SdbCloseApphelpInformation(ctx2), TRUE);

            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);
            teb::set_last_error(saved_err);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dump_search_path_part_caches_walks_both_tables_emits_diagnostics_and_handles_hazards() {
        #[repr(C)]
        #[allow(dead_code)]
        struct HashEntry {
            key: usize,
            data: usize,
            next: usize,
        }
        #[repr(C)]
        #[allow(dead_code)]
        struct HashTable {
            buckets_count: i32,
            _pad: u32,
            buckets_ptr: usize,
        }

        unsafe {
            let guard = ShowDebugStateGuard::capture();
            guard.set_env(Some("3"));
            let saved_err = teb::last_error();
            teb::set_last_error(0x1618_0339);

            // Verify diagnostic sink emits at SHIM_USER when SHIM_DEBUG_LEVEL=3 and suppresses at 0.
            assert!(emit_shim_log(SHIM_USER, "HashDump", "[   0,    0] probe.\n"));
            guard.set_env(Some("0"));
            assert!(!emit_shim_log(SHIM_USER, "HashDump", "[   0,    0] suppressed.\n"));
            guard.set_env(Some("3"));

            // Build file hash table: 3 buckets; bucket 0 has 2 chained entries, bucket 2 has 1 entry.
            let k_f0 = to_wide_z("kernel32.dll");
            let k_f1 = to_wide_z("apphelp.dll");
            let k_f2 = to_wide_z("ntdll.dll");
            let mut e_f1 = HashEntry {
                key: k_f1.as_ptr() as usize,
                data: 0x22,
                next: 0,
            };
            let mut e_f0 = HashEntry {
                key: k_f0.as_ptr() as usize,
                data: 0x11,
                next: ptr::addr_of!(e_f1) as usize,
            };
            let e_f2 = HashEntry {
                key: k_f2.as_ptr() as usize,
                data: 0x33,
                next: 0,
            };
            let mut file_buckets: [usize; 3] = [
                ptr::addr_of!(e_f0) as usize,
                0,
                ptr::addr_of!(e_f2) as usize,
            ];
            let file_table = HashTable {
                buckets_count: 3,
                _pad: 0,
                buckets_ptr: file_buckets.as_ptr() as usize,
            };

            // Build dir hash table with NULL key and unreadable key entries.
            let k_d0 = to_wide_z(r"C:\Windows\System32");
            let e_d2 = HashEntry {
                key: 0x1000,
                data: 0,
                next: 0,
            };
            let e_d1 = HashEntry {
                key: 0,
                data: 0,
                next: ptr::addr_of!(e_d2) as usize,
            };
            let e_d0 = HashEntry {
                key: k_d0.as_ptr() as usize,
                data: 0,
                next: ptr::addr_of!(e_d1) as usize,
            };
            let dir_buckets: [usize; 2] = [0, ptr::addr_of!(e_d0) as usize];
            let dir_table = HashTable {
                buckets_count: 2,
                _pad: 0,
                buckets_ptr: dir_buckets.as_ptr() as usize,
            };

            // Place SEARCHPATHPART at an unaligned offset with canaries.
            let mut part_raw = [0xA5u8; SEARCHPATHPART_SIZE + 2];
            part_raw[1..1 + SEARCHPATHPART_SIZE].fill(0);
            let part_addr = part_raw.as_mut_ptr().add(1) as usize;
            ptr::write_unaligned(
                (part_addr + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(file_table) as usize,
            );
            ptr::write_unaligned(
                (part_addr + SEARCHPATHPART_OFF_HASH_DIRS) as *mut usize,
                ptr::addr_of!(dir_table) as usize,
            );

            // Public export smoke test (emits to debugstr sink without mutating guest data).
            SdbDumpSearchPathPartCaches(part_addr as *const c_void);
            assert_eq!(part_raw[0], 0xA5);
            assert_eq!(part_raw[SEARCHPATHPART_SIZE + 1], 0xA5);

            // Callback mutation safety: mutating guest table pointers inside the callback on the
            // first entry must not disrupt or fault remaining snapshotted entries.
            let mut captured = Vec::new();
            dump_search_path_part_caches_with_sink(
                part_addr as *const c_void,
                &mut |tbl, b, c, k| {
                    if captured.is_empty() {
                        e_f0.next = 0x1000;
                        e_f1.key = 0x1000;
                        file_buckets[2] = 0x1000;
                    }
                    captured.push((tbl, b, c, k.to_owned()));
                },
            );
            assert_eq!(
                captured,
                vec![
                    (0, 0, 0, String::from("kernel32.dll")),
                    (0, 0, 1, String::from("apphelp.dll")),
                    (0, 2, 0, String::from("ntdll.dll")),
                    (1, 1, 0, String::from(r"C:\Windows\System32")),
                    (1, 1, 1, String::from("(null)")),
                    (1, 1, 2, String::from("<unreadable>")),
                ]
            );

            // Cycle detection: two-node cycle must terminate after 2 entries.
            let k_c0 = to_wide_z("cycleA");
            let k_c1 = to_wide_z("cycleB");
            let mut cyc0 = HashEntry {
                key: k_c0.as_ptr() as usize,
                data: 0,
                next: 0,
            };
            let mut cyc1 = HashEntry {
                key: k_c1.as_ptr() as usize,
                data: 0,
                next: 0,
            };
            cyc0.next = ptr::addr_of!(cyc1) as usize;
            cyc1.next = ptr::addr_of!(cyc0) as usize;
            let cyc_buckets = [cyc1.next];
            let cyc_table = HashTable {
                buckets_count: 1,
                _pad: 0,
                buckets_ptr: cyc_buckets.as_ptr() as usize,
            };
            let neg_table = HashTable {
                buckets_count: -4,
                _pad: 0,
                buckets_ptr: cyc_buckets.as_ptr() as usize,
            };
            let mut cyc_part = [0u8; SEARCHPATHPART_SIZE];
            ptr::write_unaligned(
                (cyc_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(cyc_table) as usize,
            );
            ptr::write_unaligned(
                (cyc_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_DIRS) as *mut usize,
                ptr::addr_of!(neg_table) as usize,
            );

            captured.clear();
            dump_search_path_part_caches_with_sink(
                cyc_part.as_ptr().cast::<c_void>(),
                &mut |tbl, b, c, k| captured.push((tbl, b, c, k.to_owned())),
            );
            assert_eq!(
                captured,
                vec![
                    (0, 0, 0, String::from("cycleA")),
                    (0, 0, 1, String::from("cycleB")),
                ]
            );

            // Negative guards: NULL, unmapped part, bad rgBuckets, and cBuckets > MAX_HASH_BUCKETS
            // (even when pointing at readable memory).
            captured.clear();
            dump_search_path_part_caches_with_sink(ptr::null(), &mut |t, b, c, k| {
                captured.push((t, b, c, k.to_owned()))
            });
            dump_search_path_part_caches_with_sink(
                0x1000usize as *const c_void,
                &mut |t, b, c, k| captured.push((t, b, c, k.to_owned())),
            );

            let huge_buckets_mem = vec![0usize; 64];
            let bad_table_a = HashTable {
                buckets_count: 4,
                _pad: 0,
                buckets_ptr: 0x1000,
            };
            let bad_table_b = HashTable {
                buckets_count: (MAX_HASH_BUCKETS as i32) + 1,
                _pad: 0,
                buckets_ptr: huge_buckets_mem.as_ptr() as usize,
            };
            let mut bad_part = [0u8; SEARCHPATHPART_SIZE];
            ptr::write_unaligned(
                (bad_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(bad_table_a) as usize,
            );
            ptr::write_unaligned(
                (bad_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_DIRS) as *mut usize,
                ptr::addr_of!(bad_table_b) as usize,
            );
            dump_search_path_part_caches_with_sink(
                bad_part.as_ptr().cast::<c_void>(),
                &mut |t, b, c, k| captured.push((t, b, c, k.to_owned())),
            );
            assert!(captured.is_empty());

            // Invalid page straddle: SEARCHPATHPART, HASH_ENTRY, and unterminated key straddling
            // into PAGE_NOACCESS must not fault.
            let pages = VirtualAlloc(
                ptr::null_mut(),
                0x8000,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            // 1. Straddling SEARCHPATHPART
            dump_search_path_part_caches_with_sink(
                pages.add(0x4000 - 16).cast::<c_void>(),
                &mut |t, b, c, k| captured.push((t, b, c, k.to_owned())),
            );
            assert!(captured.is_empty());

            // 2. Valid table with entry key straddling PAGE_NOACCESS -> "<unreadable>"
            for i in 0..4 {
                ptr::write_unaligned(pages.add(0x4000 - 8 + i * 2).cast::<u16>(), b'K' as u16);
            }
            let straddle_entry = HashEntry {
                key: pages.add(0x4000 - 8) as usize,
                data: 0,
                next: pages.add(0x4000 - 8) as usize, // straddling HASH_ENTRY stops cleanly
            };
            let straddle_buckets = [ptr::addr_of!(straddle_entry) as usize];
            let straddle_table = HashTable {
                buckets_count: 1,
                _pad: 0,
                buckets_ptr: straddle_buckets.as_ptr() as usize,
            };
            let mut straddle_part = [0u8; SEARCHPATHPART_SIZE];
            ptr::write_unaligned(
                (straddle_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(straddle_table) as usize,
            );
            dump_search_path_part_caches_with_sink(
                straddle_part.as_ptr().cast::<c_void>(),
                &mut |t, b, c, k| captured.push((t, b, c, k.to_owned())),
            );
            assert_eq!(captured, vec![(0, 0, 0, String::from("<unreadable>"))]);

            // Restore PAGE_READWRITE to populate a SEARCHPATHPART in page 2, then flip to
            // PAGE_READONLY and verify read-only pages dump cleanly without faulting.
            assert_eq!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, PAGE_READWRITE, &mut old_prot),
                TRUE
            );
            ptr::write_bytes(pages.add(0x4000), 0, SEARCHPATHPART_SIZE);
            let ro_key = to_wide_z("readonly.dll");
            let ro_entry = HashEntry {
                key: ro_key.as_ptr() as usize,
                data: 0,
                next: 0,
            };
            let ro_buckets = [ptr::addr_of!(ro_entry) as usize];
            let ro_table = HashTable {
                buckets_count: 1,
                _pad: 0,
                buckets_ptr: ro_buckets.as_ptr() as usize,
            };
            ptr::write_unaligned(
                (pages.add(0x4000) as usize + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(ro_table) as usize,
            );
            assert_eq!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            captured.clear();
            dump_search_path_part_caches_with_sink(
                pages.add(0x4000).cast::<c_void>(),
                &mut |t, b, c, k| captured.push((t, b, c, k.to_owned())),
            );
            assert_eq!(captured, vec![(0, 0, 0, String::from("readonly.dll"))]);
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            // Strict per-table entry bound: a chain exceeding MAX_HASH_ENTRIES_PER_TABLE stops at the cap.
            let k_bound = to_wide_z("entry");
            let mut chain_nodes: Vec<HashEntry> = (0..MAX_HASH_ENTRIES_PER_TABLE + 4)
                .map(|_| HashEntry {
                    key: k_bound.as_ptr() as usize,
                    data: 0,
                    next: 0,
                })
                .collect();
            for i in 0..chain_nodes.len() - 1 {
                let next_addr = ptr::addr_of!(chain_nodes[i + 1]) as usize;
                chain_nodes[i].next = next_addr;
            }
            let bound_buckets = [chain_nodes.as_ptr() as usize];
            let bound_table = HashTable {
                buckets_count: 1,
                _pad: 0,
                buckets_ptr: bound_buckets.as_ptr() as usize,
            };
            let mut bound_part = [0u8; SEARCHPATHPART_SIZE];
            ptr::write_unaligned(
                (bound_part.as_mut_ptr() as usize + SEARCHPATHPART_OFF_HASH_FILES) as *mut usize,
                ptr::addr_of!(bound_table) as usize,
            );
            let mut count = 0usize;
            dump_search_path_part_caches_with_sink(
                bound_part.as_ptr().cast::<c_void>(),
                &mut |_, _, _, _| count += 1,
            );
            assert_eq!(count, MAX_HASH_ENTRIES_PER_TABLE);

            SdbDumpSearchPathPartCaches(ptr::null());
            SdbDumpSearchPathPartCaches(0x1000usize as *const c_void);
            assert_eq!(teb::last_error(), 0x1618_0339);
            teb::set_last_error(saved_err);
        }
    }
}
