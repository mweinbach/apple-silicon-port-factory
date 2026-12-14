//! Retail-verified `apphelp.dll` SDB metadata, string helpers, and file-attribute
//! exports replacing Wine 12 stubs.
//!
//! ABI and behavioral contracts verified via read-only `llvm-objdump` inspection
//! of the x64 Windows `apphelp.dll` reference image:
//! - File attributes / PE image type: `ApphelpGetFileAttributes` (`0x3c1b0`),
//!   `ApphelpFreeFileAttributes` (`0x3c1a0`), `SdbGetFileImageType` (`0x4d760`),
//!   `SdbGetFileImageTypeEx` (`0x4d780`).
//! - String helpers: `SdbStringDuplicate` (`0x3ca90`), `SdbStringReplace` (`0x3cad0`),
//!   `SdbStringReplaceArray` (`0x3cb10`), `SdbEscapeApphelpURL` (`0x45790`, `.rdata`
//!   tables `0x6c5f0`/`0x6c618`), `SdbLoadString` (`0x45980`).
//! - SDB metadata & flags: `SdbGetLayerName` (`0x4db60`), `SdbGetItemFromItemRef`
//!   (`0x04210`), `SdbReadPatchBits` (`0x4a6a0`), `SdbGetEntryFlags` (`0x0db00`),
//!   `SdbSetEntryFlags` (`0x4e260`), `SdbReadEntryInformation` (`0x4ff00`),
//!   `SdbReadApphelpData` (`0x46410`), `SdbOpenApphelpDetailsDatabaseSP` (`0x3ca80`),
//!   `SdbQueryFlagInfo` (`0x439b0`), `SdbFreeFlagInfo` (`0x42f50`).

use super::*;
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile, SetFilePointerEx};
use crate::kernel32::memory::{
    inaccessible, read_terminated_bytes, read_terminated_text, GetProcessHeap, HeapAlloc, HeapFree,
};
use crate::kernel32::module::{FindResourceW, LoadResource, LockResource, SizeofResource};
use crate::kernel32::threads::CloseHandle;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_DWORD: u32 = 4;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const APPCOMPAT_FLAGS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags";
const ENTRY_FLAGS_MASK: u32 = 0x0FFF;

const MAX_DUP_WCHARS: usize = 0x0010_0000;
const MAX_REPLACE_WCHARS: usize = 0x7FFF;
const MAX_REPLACE_OUTPUT_WCHARS: usize = 0x0080_0000;
const MAX_REPLACE_ITEMS: usize = 0x0001_0000;
const PE_NT_HEADERS_MIN_EXTENT: u64 = 0x108;

const DBENTRYINFO_SIZE: usize = 40;
const APPHELP_DATA_SIZE: usize = 80;
const FLAGINFO_HEADER_SIZE: usize = 8;
const FLAGINFO_ENTRY_HEADER_SIZE: usize = 14;

/// 256-bit ASCII/Latin-1 escape bitmap from `apphelp.dll` `.rdata` (`0x6c618`).
/// Unescaped set is `*+-./0-9@A-Z_a-z`; `0x20` (' ') has its bit set (counted as
/// 3 WCHARs in the length pass, emitted as `'+'` in the write pass).
const URL_ESCAPE_BITS: [u8; 32] = [
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x13, 0x00, 0xFC, 0x00, 0x00, 0x00, 0x78, 0x01, 0x00, 0x00, 0xF8,
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
];

/// Uppercase UTF-16 hex digits from `apphelp.dll` `.rdata` (`0x6c5f0`).
const UPPER_HEX: [u16; 16] = [
    b'0' as u16,
    b'1' as u16,
    b'2' as u16,
    b'3' as u16,
    b'4' as u16,
    b'5' as u16,
    b'6' as u16,
    b'7' as u16,
    b'8' as u16,
    b'9' as u16,
    b'A' as u16,
    b'B' as u16,
    b'C' as u16,
    b'D' as u16,
    b'E' as u16,
    b'F' as u16,
];

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn format_guid_lower(g: Guid) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

unsafe fn read_wide_units(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, max_units).ok()?;
    let mut units = Vec::new();
    units.try_reserve_exact(raw.len() / 2).ok()?;
    for chunk in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Some(units)
}

unsafe fn alloc_wide_units(units: &[u16]) -> LPWSTR {
    let Some(byte_len) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return std::ptr::null_mut();
    };
    let dst = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, byte_len).cast::<u8>();
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        let le = u.to_le_bytes();
        std::ptr::copy_nonoverlapping(le.as_ptr(), dst.add(i * 2), 2);
    }
    dst.cast::<u16>()
}

unsafe fn query_reg_dword(root: HANDLE, subkey: &str, value_name: &[u16]) -> Option<u32> {
    let mut key: HANDLE = NULL;
    let rc = RegOpenKeyExW(
        root,
        to_wide_z(subkey).as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut len = 4u32;
    let qrc = RegQueryValueExW(
        key,
        value_name.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(key);
    if qrc == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

fn pe_lfanew(dos: &[u8; 64], limit: u64) -> Option<u64> {
    if dos[0] != b'M' || dos[1] != b'Z' {
        return None;
    }
    let off = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]) as u64;
    let end = off.checked_add(PE_NT_HEADERS_MIN_EXTENT)?;
    (end <= limit).then_some(off)
}

unsafe fn read_pe_machine_from_handle(handle: HANDLE, file_size: u64) -> Option<u16> {
    if file_size < 0x40 {
        return None;
    }
    let mut dos = [0u8; 64];
    let mut got = 0u32;
    if ReadFile(
        handle,
        dos.as_mut_ptr().cast(),
        64,
        &mut got,
        std::ptr::null_mut(),
    ) == FALSE
        || got != 64
    {
        return None;
    }
    let lfanew = pe_lfanew(&dos, file_size)?;
    let seek = i64::try_from(lfanew).ok()?;
    if SetFilePointerEx(handle, seek, std::ptr::null_mut(), 0) == FALSE {
        return None;
    }
    let mut nt = [0u8; 6];
    got = 0;
    if ReadFile(
        handle,
        nt.as_mut_ptr().cast(),
        6,
        &mut got,
        std::ptr::null_mut(),
    ) == FALSE
        || got != 6
    {
        return None;
    }
    if &nt[0..4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([nt[4], nt[5]]))
}

unsafe fn read_pe_machine_from_view(
    image_base: *const c_void,
    image_size: usize,
    file_size: u64,
) -> Option<u16> {
    let limit = file_size.min(image_size as u64);
    if limit < 0x40 {
        return None;
    }
    let base = image_base as usize;
    if inaccessible(base, 64, false).is_some() {
        return None;
    }
    let mut dos = [0u8; 64];
    std::ptr::copy_nonoverlapping(base as *const u8, dos.as_mut_ptr(), 64);
    let lfanew = pe_lfanew(&dos, limit)?;
    let nt_addr = base.checked_add(usize::try_from(lfanew).ok()?)?;
    if inaccessible(nt_addr, PE_NT_HEADERS_MIN_EXTENT as usize, false).is_some() {
        return None;
    }
    let mut nt = [0u8; 6];
    std::ptr::copy_nonoverlapping(nt_addr as *const u8, nt.as_mut_ptr(), 6);
    if &nt[0..4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([nt[4], nt[5]]))
}

// ---------------------------------------------------------------------------
// File Attributes & PE Image Type
// ---------------------------------------------------------------------------

/// Alias of `SdbGetFileAttributes` (`apphelp.dll` RVA `0x3c1b0`: `jmp SdbGetFileAttributes`).
pub unsafe extern "win64" fn ApphelpGetFileAttributes(
    path: LPCWSTR,
    out: *mut *mut u8,
    count: *mut u32,
) -> BOOL {
    super::file::SdbGetFileAttributes(path, out, count)
}

/// Alias of `SdbFreeFileAttributes` (`apphelp.dll` RVA `0x3c1a0`: `jmp SdbFreeFileAttributes`).
pub extern "win64" fn ApphelpFreeFileAttributes(data: *mut u8) -> BOOL {
    super::file::SdbFreeFileAttributes(data)
}

/// Reads the PE `IMAGE_FILE_HEADER.Machine` (`WORD`) for a guest PE file.
/// (`apphelp.dll` RVA `0x4d760`: tail-calls `SdbGetFileImageTypeEx(path, NULL, 0, out)`).
pub unsafe extern "win64" fn SdbGetFileImageType(path: LPCWSTR, image_type: *mut u16) -> BOOL {
    SdbGetFileImageTypeEx(path, std::ptr::null(), 0, image_type)
}

/// Reads the PE `IMAGE_FILE_HEADER.Machine` (`WORD`) from a guest file or an
/// already-mapped guest view (`apphelp.dll` RVA `0x4d780`).
pub unsafe extern "win64" fn SdbGetFileImageTypeEx(
    path: LPCWSTR,
    image_base: *const c_void,
    image_size: usize,
    image_type: *mut u16,
) -> BOOL {
    if inaccessible(image_type as usize, 2, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    image_type.write_unaligned(0);

    let Ok(win_path) = read_terminated_text(path as usize, true, 32768) else {
        return FALSE;
    };
    if win_path.is_empty() {
        return FALSE;
    }
    let clean = win_path.strip_prefix(r"\??\").unwrap_or(&win_path);
    let Ok((abs_path, host_path)) = super::file::resolve_guest_host(clean, true) else {
        return FALSE;
    };
    if !host_path.is_file() {
        return FALSE;
    }

    let handle = CreateFileW(
        to_wide_z(&abs_path).as_ptr(),
        0x8000_0000,
        1,
        NULL,
        3,
        0,
        NULL,
    );
    if handle == INVALID_HANDLE_VALUE {
        return FALSE;
    }

    let machine = (|| {
        let mut size = 0i64;
        if GetFileSizeEx(handle, &mut size) == FALSE || size <= 0 {
            return None;
        }
        let file_size = size as u64;
        if image_base.is_null() {
            read_pe_machine_from_handle(handle, file_size)
        } else {
            read_pe_machine_from_view(image_base, image_size, file_size)
        }
    })();

    CloseHandle(handle);

    let Some(machine) = machine else {
        return FALSE;
    };
    image_type.write_unaligned(machine);
    TRUE
}

// ---------------------------------------------------------------------------
// String Helpers
// ---------------------------------------------------------------------------

/// Duplicates a UTF-16 string onto the guest process heap (`HeapFree` to release).
/// (`apphelp.dll` RVA `0x3ca90` / helper `0x0a5a0`).
pub unsafe extern "win64" fn SdbStringDuplicate(src: LPCWSTR) -> LPWSTR {
    let Some(units) = read_wide_units(src, MAX_DUP_WCHARS) else {
        return std::ptr::null_mut();
    };
    alloc_wide_units(&units)
}

/// Replaces non-overlapping exact occurrences of `find` with `replace` in a new
/// process-heap UTF-16 buffer (`apphelp.dll` RVA `0x3cad0` / helper `0x3deb8`).
/// Matches retail behavior: NULL/empty `find` or `replace` duplicates `src` unchanged.
pub unsafe extern "win64" fn SdbStringReplace(
    src: LPCWSTR,
    find: LPCWSTR,
    replace: LPCWSTR,
) -> LPWSTR {
    let Some(src_units) = read_wide_units(src, MAX_REPLACE_WCHARS) else {
        return std::ptr::null_mut();
    };
    let (Some(find_units), Some(rep_units)) = (
        read_wide_units(find, MAX_REPLACE_WCHARS),
        read_wide_units(replace, MAX_REPLACE_WCHARS),
    ) else {
        return alloc_wide_units(&src_units);
    };
    if find_units.is_empty() || rep_units.is_empty() || find_units.len() > src_units.len() {
        return alloc_wide_units(&src_units);
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    let flen = find_units.len();
    while i < src_units.len() {
        if i + flen <= src_units.len() && &src_units[i..i + flen] == find_units.as_slice() {
            if out.len().saturating_add(rep_units.len()) > MAX_REPLACE_OUTPUT_WCHARS {
                return std::ptr::null_mut();
            }
            out.extend_from_slice(&rep_units);
            i += flen;
        } else {
            if out.len() >= MAX_REPLACE_OUTPUT_WCHARS {
                return std::ptr::null_mut();
            }
            out.push(src_units[i]);
            i += 1;
        }
    }
    alloc_wide_units(&out)
}

/// Applies `SdbStringReplace` sequentially across parallel `(find, replace)` arrays
/// (`apphelp.dll` RVA `0x3cb10` / helper `0x3e0f0`).
pub unsafe extern "win64" fn SdbStringReplaceArray(
    src: LPCWSTR,
    find_arr: *const LPCWSTR,
    replace_arr: *const LPCWSTR,
    count: usize,
) -> LPWSTR {
    if src.is_null() {
        return std::ptr::null_mut();
    }
    if find_arr.is_null() || replace_arr.is_null() || count == 0 {
        return SdbStringDuplicate(src);
    }
    if count > MAX_REPLACE_ITEMS {
        return std::ptr::null_mut();
    }
    let Some(arr_bytes) = count.checked_mul(std::mem::size_of::<LPCWSTR>()) else {
        return std::ptr::null_mut();
    };
    if inaccessible(find_arr as usize, arr_bytes, false).is_some()
        || inaccessible(replace_arr as usize, arr_bytes, false).is_some()
    {
        return std::ptr::null_mut();
    }

    let mut cur: LPCWSTR = src;
    let mut owned: LPWSTR = std::ptr::null_mut();
    for i in 0..count {
        let f = find_arr.add(i).read_unaligned();
        let r = replace_arr.add(i).read_unaligned();
        let next = SdbStringReplace(cur, f, r);
        if !owned.is_null() {
            let _ = HeapFree(GetProcessHeap(), 0, owned.cast());
        }
        if next.is_null() {
            return std::ptr::null_mut();
        }
        owned = next;
        cur = next;
    }
    owned
}

/// Escapes a UTF-16 string for AppHelp URL parameters (`apphelp.dll` RVA `0x45790`).
///
/// Mirrors the retail two-pass behavior:
/// - Pass 1 reserves 6 WCHARs for `ch > 0xFF`, 3 WCHARs when the bit in `URL_ESCAPE_BITS`
///   is set (including `0x20`), and 1 WCHAR otherwise. If `*cch_out < reserved + 1`,
///   writes `reserved + 1` to `*cch_out` and returns `FALSE`.
/// - Pass 2 emits `'+'` for `0x20`, `%uXXXX` for `ch > 0xFF`, `%XX` for escaped `<= 0xFF`,
///   and literal `ch` otherwise, NUL-terminates, writes `reserved` to `*cch_out`, and
///   returns `TRUE`.
pub unsafe extern "win64" fn SdbEscapeApphelpURL(
    out: LPWSTR,
    cch_out: *mut u32,
    input: LPCWSTR,
) -> BOOL {
    if inaccessible(cch_out as usize, 4, true).is_some() {
        return FALSE;
    }
    let Some(units) = read_wide_units(input, MAX_DUP_WCHARS) else {
        return FALSE;
    };

    let mut reported_len = 0u32;
    for &ch in &units {
        let add = if (ch & 0xFF00) != 0 {
            6u32
        } else if (URL_ESCAPE_BITS[(ch >> 3) as usize] & (1u8 << (ch & 7))) != 0 {
            3u32
        } else {
            1u32
        };
        let Some(next) = reported_len.checked_add(add) else {
            return FALSE;
        };
        reported_len = next;
    }
    let Some(needed_with_nul) = reported_len.checked_add(1) else {
        return FALSE;
    };

    let cap = cch_out.read_unaligned();
    if cap < needed_with_nul {
        cch_out.write_unaligned(needed_with_nul);
        return FALSE;
    }

    let mut escaped: Vec<u16> = Vec::with_capacity(needed_with_nul as usize);
    for &ch in &units {
        if ch == 0x0020 {
            escaped.push(b'+' as u16);
        } else if (ch & 0xFF00) != 0 {
            escaped.push(b'%' as u16);
            escaped.push(b'u' as u16);
            escaped.push(UPPER_HEX[((ch >> 12) & 0xF) as usize]);
            escaped.push(UPPER_HEX[((ch >> 8) & 0xF) as usize]);
            escaped.push(UPPER_HEX[((ch >> 4) & 0xF) as usize]);
            escaped.push(UPPER_HEX[(ch & 0xF) as usize]);
        } else if (URL_ESCAPE_BITS[(ch >> 3) as usize] & (1u8 << (ch & 7))) != 0 {
            escaped.push(b'%' as u16);
            escaped.push(UPPER_HEX[((ch >> 4) & 0xF) as usize]);
            escaped.push(UPPER_HEX[(ch & 0xF) as usize]);
        } else {
            escaped.push(ch);
        }
    }
    escaped.push(0);

    if out.is_null() {
        if !units.is_empty() {
            return FALSE;
        }
    } else {
        let byte_len = escaped.len() * 2;
        if inaccessible(out as usize, byte_len, true).is_some() {
            return FALSE;
        }
        let dst = out.cast::<u8>();
        for (i, &u) in escaped.iter().enumerate() {
            let le = u.to_le_bytes();
            std::ptr::copy_nonoverlapping(le.as_ptr(), dst.add(i * 2), 2);
        }
    }

    cch_out.write_unaligned(reported_len);
    TRUE
}

/// Loads a UTF-16 string from a module's `RT_STRING` resource table (`apphelp.dll` RVA `0x45980`).
/// When `cch_max == 0`, writes the read-only resource pointer to `*(buf as *mut *const u16)`
/// and returns the string length in WCHARs.
pub unsafe extern "win64" fn SdbLoadString(
    hmodule: HMODULE,
    id: u32,
    buf: LPWSTR,
    cch_max: u32,
) -> i32 {
    if buf.is_null() {
        return 0;
    }

    let write_empty = || {
        if cch_max != 0 && inaccessible(buf as usize, 2, true).is_none() {
            buf.write_unaligned(0);
        }
    };

    let block_id = ((id as u16) >> 4) + 1;
    let hres = FindResourceW(hmodule, block_id as usize as LPCWSTR, 6usize as LPCWSTR);
    if hres.is_null() {
        write_empty();
        return 0;
    }
    let res_size = SizeofResource(hmodule, hres) as usize;
    let hmem = LoadResource(hmodule, hres);
    let data = LockResource(hmem).cast::<u8>();
    if data.is_null() || res_size < 2 || inaccessible(data as usize, res_size, false).is_some() {
        write_empty();
        return 0;
    }

    let slot = (id & 0xF) as usize;
    let mut off = 0usize;
    let (text_ptr, len) = {
        let mut found = None;
        for step in 0..=slot {
            if off.checked_add(2).is_none_or(|end| end > res_size) {
                break;
            }
            let count = u16::from_le_bytes([*data.add(off), *data.add(off + 1)]) as usize;
            let text_off = off + 2;
            let Some(next_off) = count.checked_mul(2).and_then(|b| text_off.checked_add(b)) else {
                break;
            };
            if next_off > res_size {
                break;
            }
            if step == slot {
                found = Some((data.add(text_off), count));
                break;
            }
            off = next_off;
        }
        match found {
            Some(pair) => pair,
            None => {
                write_empty();
                return 0;
            }
        }
    };

    if cch_max == 0 {
        if inaccessible(buf as usize, std::mem::size_of::<*const u16>(), true).is_some() {
            return 0;
        }
        buf.cast::<*const u16>()
            .write_unaligned(text_ptr.cast::<u16>());
        return len as i32;
    }

    let copy_chars = len.min((cch_max - 1) as usize);
    let Some(write_bytes) = copy_chars.checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return 0;
    };
    if inaccessible(buf as usize, write_bytes, true).is_some() {
        return 0;
    }
    if copy_chars > 0 {
        std::ptr::copy_nonoverlapping(text_ptr, buf.cast::<u8>(), copy_chars * 2);
    }
    buf.add(copy_chars).write_unaligned(0);
    copy_chars as i32
}

// ---------------------------------------------------------------------------
// SDB Metadata, Patch Bits, Entry Flags, AppHelp Data, Flag Info
// ---------------------------------------------------------------------------

/// Opens the default AppHelp details database (`apphelp.dll` RVA `0x3ca80`:
/// `xor ecx, ecx; jmp SdbOpenApphelpDetailsDatabase`).
pub unsafe extern "win64" fn SdbOpenApphelpDetailsDatabaseSP() -> HANDLE {
    SdbOpenApphelpDetailsDatabase(std::ptr::null())
}

/// Returns the `TAG_NAME` string pointer for a `TAG_LAYER` `TAGREF` (`apphelp.dll` RVA `0x4db60`).
pub unsafe extern "win64" fn SdbGetLayerName(hsdb: HANDLE, tr_layer: u32) -> LPCWSTR {
    let mut pdb: HANDLE = NULL;
    let mut ti_layer = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_layer, &mut pdb, &mut ti_layer) == FALSE {
        return std::ptr::null();
    }
    let ti_name = SdbFindFirstTag(pdb, ti_layer, TAG_NAME);
    if ti_name == TAGID_NULL {
        return std::ptr::null();
    }
    SdbGetStringTagPtr(pdb, ti_name)
}

/// Resolves an item-reference `TAGREF` (e.g., `TAG_SHIM_REF`, `TAG_PATCH_REF`, `TAG_FLAG_REF`)
/// to its target item `TAGREF` via direct `t_tagid` DWORD or `TAG_LIBRARY` name lookup
/// (`apphelp.dll` RVA `0x04210`).
pub unsafe extern "win64" fn SdbGetItemFromItemRef(
    hsdb: HANDLE,
    tr_item_ref: u32,
    t_name: u16,
    t_tagid: u16,
    t_item: u16,
) -> u32 {
    let mut pdb: HANDLE = NULL;
    let mut ti_ref = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_item_ref, &mut pdb, &mut ti_ref) == FALSE {
        return TAGID_NULL;
    }

    let ti_item = {
        let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(db) = state.pdbs.get(&(pdb as usize)) else {
            return TAGID_NULL;
        };
        let direct = db
            .find_child(ti_ref, t_tagid)
            .map(|t| db.read_dword(t, TAGID_NULL))
            .filter(|&id| id != TAGID_NULL && db.contains_record(id));
        if let Some(found) = direct {
            found
        } else {
            let Some(name) = db
                .find_child(ti_ref, t_name)
                .and_then(|t| db.read_string(t))
            else {
                return TAGID_NULL;
            };
            let Some(database) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
                return TAGID_NULL;
            };
            let Some(library) = db.find_child(database, TAG_LIBRARY) else {
                return TAGID_NULL;
            };
            db.named_tag(library, t_item, t_name, &name)
        }
    };

    if ti_item == TAGID_NULL {
        return TAGID_NULL;
    }
    let mut tr_out = TAGID_NULL;
    if SdbTagIDToTagRef(hsdb, pdb, ti_item, &mut tr_out) == FALSE {
        return TAGID_NULL;
    }
    tr_out
}

/// Reads `TAG_PATCH_BITS` from the `TAG_PATCH` referenced by `tr_patch_ref`
/// (`apphelp.dll` RVA `0x4a6a0`). Updates `*buf_size` with the required byte count.
pub unsafe extern "win64" fn SdbReadPatchBits(
    hsdb: HANDLE,
    tr_patch_ref: u32,
    buf: *mut u8,
    buf_size: *mut u32,
) -> BOOL {
    if inaccessible(buf_size as usize, 4, true).is_some() {
        return FALSE;
    }
    let mut pdb: HANDLE = NULL;
    let mut ti_ref = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_patch_ref, &mut pdb, &mut ti_ref) == FALSE {
        return FALSE;
    }
    let ti_name = SdbFindFirstTag(pdb, ti_ref, TAG_NAME);
    if ti_name == TAGID_NULL || SdbGetStringTagPtr(pdb, ti_name).is_null() {
        return FALSE;
    }
    let tr_patch = SdbGetItemFromItemRef(hsdb, tr_patch_ref, TAG_NAME, TAG_PATCH_TAGID, TAG_PATCH);
    if tr_patch == TAGID_NULL {
        return FALSE;
    }
    let tr_bits = SdbFindFirstTagRef(hsdb, tr_patch, TAG_PATCH_BITS);
    if tr_bits == TAGID_NULL {
        return FALSE;
    }

    let mut bits_pdb: HANDLE = NULL;
    let mut ti_bits = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_bits, &mut bits_pdb, &mut ti_bits) == FALSE {
        return FALSE;
    }

    let bytes_copy = {
        let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(db) = state.pdbs.get(&(bits_pdb as usize)) else {
            return FALSE;
        };
        if (db.tag_at(ti_bits) & TAG_TYPE_MASK) != TAG_TYPE_BINARY {
            return FALSE;
        }
        let Some((off, sz, _)) = db.record_bounds(ti_bits) else {
            return FALSE;
        };
        if sz == 0 || sz > u32::MAX as usize {
            return FALSE;
        }
        let Some(slice) = db.bytes.get(off..off + sz) else {
            return FALSE;
        };
        slice.to_vec()
    };

    let needed = bytes_copy.len() as u32;
    let cap = buf_size.read_unaligned();
    buf_size.write_unaligned(needed);
    if needed > cap || buf.is_null() || inaccessible(buf as usize, bytes_copy.len(), true).is_some()
    {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes_copy.as_ptr(), buf, bytes_copy.len());
    TRUE
}

/// Reads guest-local entry flags from `HKLM` and `HKCU`
/// `Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\{guid}`, masked to `0x0FFF`
/// (`apphelp.dll` RVA `0x0db00`).
pub unsafe extern "win64" fn SdbGetEntryFlags(guid: *const Guid, flags_out: *mut u32) -> BOOL {
    if inaccessible(guid as usize, 16, false).is_some()
        || inaccessible(flags_out as usize, 4, true).is_some()
    {
        return FALSE;
    }
    let val_name = to_wide_z(&format_guid_lower(guid.read_unaligned()));
    let mut flags =
        query_reg_dword(HKEY_LOCAL_MACHINE, APPCOMPAT_FLAGS_KEY, &val_name).unwrap_or(0);
    if let Some(user_flags) = query_reg_dword(HKEY_CURRENT_USER, APPCOMPAT_FLAGS_KEY, &val_name) {
        flags |= user_flags;
    }
    flags_out.write_unaligned(flags & ENTRY_FLAGS_MASK);
    TRUE
}

/// Persists guest-local entry flags under
/// `HKCU\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\{guid}`
/// (`apphelp.dll` RVA `0x4e260`).
pub unsafe extern "win64" fn SdbSetEntryFlags(guid: *const Guid, flags: u32) -> BOOL {
    if inaccessible(guid as usize, 16, false).is_some() {
        return FALSE;
    }
    let val_name = to_wide_z(&format_guid_lower(guid.read_unaligned()));
    let mut key: HANDLE = NULL;
    let rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        to_wide_z(APPCOMPAT_FLAGS_KEY).as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_SET_VALUE | KEY_QUERY_VALUE,
        std::ptr::null_mut(),
        &mut key,
        std::ptr::null_mut(),
    );
    if rc != ERROR_SUCCESS {
        return FALSE;
    }
    let data = flags.to_le_bytes();
    let set_rc = RegSetValueExW(key, val_name.as_ptr(), 0, REG_DWORD, data.as_ptr(), 4);
    RegCloseKey(key);
    BOOL::from(set_rc == ERROR_SUCCESS)
}

/// Reads the 40-byte `DBENTRYINFO` (`guidID`, `dwFlags`, `tiData`, `guidDB`) for a
/// `TAG_EXE` `TAGREF` (`apphelp.dll` RVA `0x4ff00`).
pub unsafe extern "win64" fn SdbReadEntryInformation(
    hsdb: HANDLE,
    tr_exe: u32,
    entry_info: *mut u8,
) -> BOOL {
    let mut pdb: HANDLE = NULL;
    let mut ti_exe = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_exe, &mut pdb, &mut ti_exe) == FALSE {
        return FALSE;
    }
    let ti_id = SdbFindFirstTag(pdb, ti_exe, TAG_EXE_ID);
    if ti_id == TAGID_NULL {
        return FALSE;
    }

    let id_exact_16 = {
        let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .pdbs
            .get(&(pdb as usize))
            .and_then(|db| {
                ((db.tag_at(ti_id) & TAG_TYPE_MASK) == TAG_TYPE_BINARY)
                    .then(|| db.record_bounds(ti_id))
                    .flatten()
            })
            .is_some_and(|(_, sz, _)| sz == 16)
    };
    if !id_exact_16 {
        return FALSE;
    }

    let mut raw = [0u8; DBENTRYINFO_SIZE];
    if SdbReadBinaryTag(pdb, ti_id, raw.as_mut_ptr(), 16) == FALSE {
        return FALSE;
    }
    let mut guid_db = Guid::ZERO;
    if SdbGetDatabaseID(pdb, &mut guid_db) == FALSE {
        return FALSE;
    }

    let guid_id = std::ptr::read_unaligned(raw.as_ptr().cast::<Guid>());
    let mut dw_flags = 0u32;
    if SdbGetEntryFlags(&guid_id, &mut dw_flags) == FALSE {
        dw_flags = 0;
    }
    let ti_data = SdbFindFirstTag(pdb, ti_exe, TAG_DATA);

    raw[16..20].copy_from_slice(&dw_flags.to_le_bytes());
    raw[20..24].copy_from_slice(&ti_data.to_le_bytes());
    raw[24..28].copy_from_slice(&guid_db.d1.to_le_bytes());
    raw[28..30].copy_from_slice(&guid_db.d2.to_le_bytes());
    raw[30..32].copy_from_slice(&guid_db.d3.to_le_bytes());
    raw[32..40].copy_from_slice(&guid_db.d4);

    if !entry_info.is_null() {
        if inaccessible(entry_info as usize, DBENTRYINFO_SIZE, true).is_some() {
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(raw.as_ptr(), entry_info, DBENTRYINFO_SIZE);
    }
    TRUE
}

/// Reads the 80-byte `APPHELP_DATA` summary from a `TAG_EXE`'s child `TAG_APPHELP`
/// (`apphelp.dll` RVA `0x46410`). Fails when `dwSeverity == 0`.
pub unsafe extern "win64" fn SdbReadApphelpData(
    hsdb: HANDLE,
    tr_exe: u32,
    data_out: *mut u8,
) -> BOOL {
    if !data_out.is_null() {
        if inaccessible(data_out as usize, APPHELP_DATA_SIZE, true).is_some() {
            return FALSE;
        }
        std::ptr::write_bytes(data_out, 0, APPHELP_DATA_SIZE);
    }

    let mut pdb: HANDLE = NULL;
    let mut ti_exe = TAGID_NULL;
    if SdbGetTagIDFromTagRef(hsdb, tr_exe, &mut pdb, &mut ti_exe) == FALSE {
        return FALSE;
    }
    let ti_apphelp = SdbFindFirstTag(pdb, ti_exe, TAG_APPHELP);
    if ti_apphelp == TAGID_NULL {
        return FALSE;
    }
    if data_out.is_null() {
        return TRUE;
    }

    let mut raw = [0u8; APPHELP_DATA_SIZE];
    raw[0x18..0x1C].copy_from_slice(&tr_exe.to_le_bytes());

    let ti_flags = SdbFindFirstTag(pdb, ti_apphelp, TAG_FLAGS);
    if ti_flags != TAGID_NULL {
        let flags = SdbReadDWORDTag(pdb, ti_flags, 0);
        raw[0x00..0x04].copy_from_slice(&flags.to_le_bytes());
    }

    let ti_severity = SdbFindFirstTag(pdb, ti_apphelp, TAG_PROBLEMSEVERITY);
    let severity = if ti_severity != TAGID_NULL {
        SdbReadDWORDTag(pdb, ti_severity, 0)
    } else {
        0
    };
    if severity == 0 {
        return FALSE;
    }
    raw[0x04..0x08].copy_from_slice(&severity.to_le_bytes());

    let ti_help = SdbFindFirstTag(pdb, ti_apphelp, TAG_HTMLHELPID);
    if ti_help != TAGID_NULL {
        let help_id = SdbReadDWORDTag(pdb, ti_help, 0);
        raw[0x08..0x0C].copy_from_slice(&help_id.to_le_bytes());
    }

    let ti_app_name = SdbFindFirstTag(pdb, ti_exe, TAG_APP_NAME);
    if ti_app_name != TAGID_NULL {
        let ptr = SdbGetStringTagPtr(pdb, ti_app_name) as usize;
        raw[0x10..0x18].copy_from_slice(&ptr.to_le_bytes());
    }

    std::ptr::copy_nonoverlapping(raw.as_ptr(), data_out, APPHELP_DATA_SIZE);
    TRUE
}

/// Walks a packed `FLAGINFO` buffer (`[+4] i32 count`, `[+8..]` variable entries of
/// `{ u64 mask, u32 entry_size, u16 tag, WCHAR cmdline[] }`) and returns the inline
/// command-line pointer for the matching `(tag, flag_mask)` (`apphelp.dll` RVA `0x439b0`).
pub unsafe extern "win64" fn SdbQueryFlagInfo(
    flag_info: *const u8,
    tag: u16,
    flag_mask: u64,
    cmd_line_out: *mut LPCWSTR,
) -> BOOL {
    if inaccessible(flag_info as usize, FLAGINFO_HEADER_SIZE, false).is_some() {
        return FALSE;
    }
    if !cmd_line_out.is_null()
        && inaccessible(cmd_line_out as usize, std::mem::size_of::<LPCWSTR>(), true).is_some()
    {
        return FALSE;
    }

    let mut hdr = [0u8; FLAGINFO_HEADER_SIZE];
    std::ptr::copy_nonoverlapping(flag_info, hdr.as_mut_ptr(), FLAGINFO_HEADER_SIZE);
    let count = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let size = u32::from_le_bytes(hdr[..4].try_into().unwrap()) as usize;
    if !(1..=65536).contains(&count)
        || size < FLAGINFO_HEADER_SIZE + count as usize * FLAGINFO_ENTRY_HEADER_SIZE
        || size > 16 * 1024 * 1024
    {
        return FALSE;
    }
    let mut remaining = size - FLAGINFO_HEADER_SIZE;

    let Some(mut cur) = (flag_info as usize).checked_add(FLAGINFO_HEADER_SIZE) else {
        return FALSE;
    };
    for _ in 0..count {
        if remaining < FLAGINFO_ENTRY_HEADER_SIZE
            || inaccessible(cur, FLAGINFO_ENTRY_HEADER_SIZE, false).is_some()
        {
            return FALSE;
        }
        let mut entry_hdr = [0u8; FLAGINFO_ENTRY_HEADER_SIZE];
        std::ptr::copy_nonoverlapping(
            cur as *const u8,
            entry_hdr.as_mut_ptr(),
            FLAGINFO_ENTRY_HEADER_SIZE,
        );
        let entry_mask = u64::from_le_bytes([
            entry_hdr[0],
            entry_hdr[1],
            entry_hdr[2],
            entry_hdr[3],
            entry_hdr[4],
            entry_hdr[5],
            entry_hdr[6],
            entry_hdr[7],
        ]);
        let entry_size =
            u32::from_le_bytes([entry_hdr[8], entry_hdr[9], entry_hdr[10], entry_hdr[11]]) as usize;
        let entry_tag = u16::from_le_bytes([entry_hdr[12], entry_hdr[13]]);

        if entry_size < FLAGINFO_ENTRY_HEADER_SIZE || entry_size > remaining {
            return FALSE;
        }
        remaining -= entry_size;
        if entry_tag == tag && entry_mask == flag_mask {
            if !cmd_line_out.is_null() {
                let cap = (entry_size - FLAGINFO_ENTRY_HEADER_SIZE) / 2;
                if read_terminated_bytes::<2>(cur + FLAGINFO_ENTRY_HEADER_SIZE, cap).is_err() {
                    return FALSE;
                }
                cmd_line_out.write_unaligned((cur + FLAGINFO_ENTRY_HEADER_SIZE) as LPCWSTR);
            }
            return TRUE;
        }
        let Some(next) = cur.checked_add(entry_size) else {
            return FALSE;
        };
        cur = next;
    }
    FALSE
}

/// Frees a process-heap `FLAGINFO` buffer; NULL succeeds (`apphelp.dll` RVA `0x42f50`).
pub unsafe extern "win64" fn SdbFreeFlagInfo(flag_info: *mut c_void) -> BOOL {
    if !flag_info.is_null() {
        return HeapFree(GetProcessHeap(), 0, flag_info);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::RegDeleteValueW;
    use crate::com::guid;
    use crate::strings::read_wide_z;

    fn wide_bytes(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in to_wide_z(s) {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    fn build_minimal_pe(machine: u16, include_rt_string: bool) -> Vec<u8> {
        let mut img = vec![0u8; 4096];
        let wr16 =
            |buf: &mut [u8], at: usize, v: u16| buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let wr32 =
            |buf: &mut [u8], at: usize, v: u32| buf[at..at + 4].copy_from_slice(&v.to_le_bytes());

        wr16(&mut img, 0, 0x5A4D); // MZ
        wr32(&mut img, 0x3C, 0x80); // e_lfanew
        wr32(&mut img, 0x80, 0x0000_4550); // PE\0\0
        wr16(&mut img, 0x84, machine);
        wr16(&mut img, 0x80 + 20, 240); // SizeOfOptionalHeader
        let opt = 0x80 + 24;
        wr16(
            &mut img,
            opt,
            if machine == 0x014C { 0x010B } else { 0x020B },
        );
        wr32(&mut img, opt + 56, 4096); // SizeOfImage
        wr32(&mut img, opt + 108, 16); // NumberOfRvaAndSizes

        if include_rt_string {
            const ROOT: usize = 0x400;
            const DIR_FLAG: u32 = 0x8000_0000;
            wr32(&mut img, opt + 128, ROOT as u32);
            wr32(&mut img, opt + 132, 0x200);
            // Level 1: RT_STRING (6)
            wr16(&mut img, ROOT + 14, 1);
            wr32(&mut img, ROOT + 16, 6);
            wr32(&mut img, ROOT + 20, DIR_FLAG | 0x20);
            // Level 2: block 2 (string IDs 16..=31)
            wr16(&mut img, ROOT + 0x20 + 14, 1);
            wr32(&mut img, ROOT + 0x20 + 16, 2);
            wr32(&mut img, ROOT + 0x20 + 20, DIR_FLAG | 0x40);
            // Level 3: language 0x0409
            wr16(&mut img, ROOT + 0x40 + 14, 1);
            wr32(&mut img, ROOT + 0x40 + 16, 0x0409);
            wr32(&mut img, ROOT + 0x40 + 20, 0x60);
            // Data entry -> RVA 0x600
            let mut tbl = Vec::<u16>::new();
            for slot in 0..16 {
                let text = match slot {
                    1 => "Alpha",
                    3 => "Compat\u{00E9}",
                    _ => "",
                };
                let units: Vec<u16> = text.encode_utf16().collect();
                tbl.push(units.len() as u16);
                tbl.extend_from_slice(&units);
            }
            let tbl_bytes: Vec<u8> = tbl.iter().flat_map(|u| u.to_le_bytes()).collect();
            img[0x600..0x600 + tbl_bytes.len()].copy_from_slice(&tbl_bytes);
            wr32(&mut img, ROOT + 0x60, 0x600);
            wr32(&mut img, ROOT + 0x64, tbl_bytes.len() as u32);
        }
        img
    }

    fn build_rich_sdb(db_guid: Guid, exe_guid: Guid, patch_bytes: &[u8]) -> Vec<u8> {
        let mut st_items = Vec::new();
        let mut add_str = |s: &str| -> u32 {
            let rel = (st_items.len() as u32) + 6;
            let raw = wide_bytes(s);
            st_items.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            st_items.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            st_items.extend_from_slice(&raw);
            rel
        };
        let s_db = add_str("RetailTestDB");
        let s_layer = add_str("WIN10LAYER");
        let s_patch_direct = add_str("DirectPatch");
        let s_patch_named = add_str("NamedPatch");
        let s_app = add_str("TestApplication");
        let s_data_name = add_str("Key");

        // Build LIBRARY with two TAG_PATCH records (we compute their TAGIDs after layout,
        // or place TAG_DATABASE first so LIBRARY offsets are exact).
        let mut patch1_body = Vec::new();
        patch1_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        patch1_body.extend_from_slice(&s_patch_direct.to_le_bytes());
        patch1_body.extend_from_slice(&TAG_PATCH_BITS.to_le_bytes());
        patch1_body.extend_from_slice(&(patch_bytes.len() as u32).to_le_bytes());
        patch1_body.extend_from_slice(patch_bytes);

        let mut patch2_body = Vec::new();
        patch2_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        patch2_body.extend_from_slice(&s_patch_named.to_le_bytes());
        patch2_body.extend_from_slice(&TAG_PATCH_BITS.to_le_bytes());
        patch2_body.extend_from_slice(&3u32.to_le_bytes());
        patch2_body.extend_from_slice(&[0xDE, 0xAD, 0x42]);

        let mut lib_body = Vec::new();
        let patch1_rel_in_lib = lib_body.len();
        lib_body.extend_from_slice(&TAG_PATCH.to_le_bytes());
        lib_body.extend_from_slice(&(patch1_body.len() as u32).to_le_bytes());
        lib_body.extend_from_slice(&patch1_body);
        lib_body.extend_from_slice(&TAG_PATCH.to_le_bytes());
        lib_body.extend_from_slice(&(patch2_body.len() as u32).to_le_bytes());
        lib_body.extend_from_slice(&patch2_body);

        // Compute absolute TAGID of patch1:
        // Header (12) + TAG_DATABASE hdr (6) + db_prefix_len + TAG_LIBRARY hdr (6) + patch1_rel_in_lib
        let mut db_prefix = Vec::new();
        db_prefix.extend_from_slice(&TAG_NAME.to_le_bytes());
        db_prefix.extend_from_slice(&s_db.to_le_bytes());
        db_prefix.extend_from_slice(&TAG_DATABASE_ID.to_le_bytes());
        db_prefix.extend_from_slice(&16u32.to_le_bytes());
        db_prefix.extend_from_slice(&db_guid.d1.to_le_bytes());
        db_prefix.extend_from_slice(&db_guid.d2.to_le_bytes());
        db_prefix.extend_from_slice(&db_guid.d3.to_le_bytes());
        db_prefix.extend_from_slice(&db_guid.d4);

        let patch1_tagid = (SDB_HEADER_SIZE + 6 + db_prefix.len() + 6 + patch1_rel_in_lib) as u32;

        let mut db_body = db_prefix;
        db_body.extend_from_slice(&TAG_LIBRARY.to_le_bytes());
        db_body.extend_from_slice(&(lib_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&lib_body);

        // TAG_LAYER
        let mut layer_body = Vec::new();
        layer_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        layer_body.extend_from_slice(&s_layer.to_le_bytes());
        db_body.extend_from_slice(&TAG_LAYER.to_le_bytes());
        db_body.extend_from_slice(&(layer_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&layer_body);

        // TAG_EXE #1: valid EXE_ID, DATA, APPHELP (severity=4), two PATCH_REFs (direct + named)
        let mut exe1_body = Vec::new();
        exe1_body.extend_from_slice(&TAG_APP_NAME.to_le_bytes());
        exe1_body.extend_from_slice(&s_app.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_EXE_ID.to_le_bytes());
        exe1_body.extend_from_slice(&16u32.to_le_bytes());
        exe1_body.extend_from_slice(&exe_guid.d1.to_le_bytes());
        exe1_body.extend_from_slice(&exe_guid.d2.to_le_bytes());
        exe1_body.extend_from_slice(&exe_guid.d3.to_le_bytes());
        exe1_body.extend_from_slice(&exe_guid.d4);

        let mut data_body = Vec::new();
        data_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        data_body.extend_from_slice(&s_data_name.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_DATA.to_le_bytes());
        exe1_body.extend_from_slice(&(data_body.len() as u32).to_le_bytes());
        exe1_body.extend_from_slice(&data_body);

        let mut ah_body = Vec::new();
        ah_body.extend_from_slice(&TAG_FLAGS.to_le_bytes());
        ah_body.extend_from_slice(&7u32.to_le_bytes());
        ah_body.extend_from_slice(&TAG_PROBLEMSEVERITY.to_le_bytes());
        ah_body.extend_from_slice(&4u32.to_le_bytes());
        ah_body.extend_from_slice(&TAG_HTMLHELPID.to_le_bytes());
        ah_body.extend_from_slice(&901u32.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_APPHELP.to_le_bytes());
        exe1_body.extend_from_slice(&(ah_body.len() as u32).to_le_bytes());
        exe1_body.extend_from_slice(&ah_body);

        let mut pref1 = Vec::new();
        pref1.extend_from_slice(&TAG_NAME.to_le_bytes());
        pref1.extend_from_slice(&s_patch_direct.to_le_bytes());
        pref1.extend_from_slice(&TAG_PATCH_TAGID.to_le_bytes());
        pref1.extend_from_slice(&patch1_tagid.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_PATCH_REF.to_le_bytes());
        exe1_body.extend_from_slice(&(pref1.len() as u32).to_le_bytes());
        exe1_body.extend_from_slice(&pref1);

        let mut pref2 = Vec::new();
        pref2.extend_from_slice(&TAG_NAME.to_le_bytes());
        pref2.extend_from_slice(&s_patch_named.to_le_bytes());
        exe1_body.extend_from_slice(&TAG_PATCH_REF.to_le_bytes());
        exe1_body.extend_from_slice(&(pref2.len() as u32).to_le_bytes());
        exe1_body.extend_from_slice(&pref2);

        db_body.extend_from_slice(&TAG_EXE.to_le_bytes());
        db_body.extend_from_slice(&(exe1_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&exe1_body);

        // TAG_EXE #2: APPHELP with zero severity (must fail SdbReadApphelpData) and no EXE_ID
        let mut exe2_body = Vec::new();
        let mut ah2_body = Vec::new();
        ah2_body.extend_from_slice(&TAG_FLAGS.to_le_bytes());
        ah2_body.extend_from_slice(&1u32.to_le_bytes());
        exe2_body.extend_from_slice(&TAG_APPHELP.to_le_bytes());
        exe2_body.extend_from_slice(&(ah2_body.len() as u32).to_le_bytes());
        exe2_body.extend_from_slice(&ah2_body);
        db_body.extend_from_slice(&TAG_EXE.to_le_bytes());
        db_body.extend_from_slice(&(exe2_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&exe2_body);

        let mut bytes = PdbData::empty().bytes;
        bytes.extend_from_slice(&TAG_DATABASE.to_le_bytes());
        bytes.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&db_body);
        bytes.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
        bytes.extend_from_slice(&(st_items.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&st_items);
        bytes
    }

    #[test]
    fn file_attributes_alias_and_image_type_detect_pe_machines() {
        let dir = std::env::temp_dir().join(format!("apphelp_retail_pe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\apphelp-pe", &dir);

        let pe64 = build_minimal_pe(0x8664, false);
        let pe32 = build_minimal_pe(0x014C, false);
        let pe_arm64 = build_minimal_pe(0xAA64, false);
        std::fs::write(dir.join("amd64.exe"), &pe64).unwrap();
        std::fs::write(dir.join("i386.exe"), &pe32).unwrap();
        std::fs::write(dir.join("notpe.bin"), b"plain text bytes").unwrap();
        std::fs::write(dir.join("empty.bin"), b"").unwrap();

        let p_amd64 = to_wide_z(r"Q:\apphelp-pe\amd64.exe");
        let p_i386 = to_wide_z(r"Q:\apphelp-pe\i386.exe");
        let p_notpe = to_wide_z(r"Q:\apphelp-pe\notpe.bin");
        let p_empty = to_wide_z(r"Q:\apphelp-pe\empty.bin");
        let p_missing = to_wide_z(r"Q:\apphelp-pe\missing.exe");

        unsafe {
            // ApphelpGetFileAttributes / ApphelpFreeFileAttributes alias check
            let mut attrs: *mut u8 = std::ptr::null_mut();
            let mut count = 0u32;
            assert_eq!(
                ApphelpGetFileAttributes(p_amd64.as_ptr(), &mut attrs, &mut count),
                TRUE
            );
            assert!(!attrs.is_null() && count >= 3);
            assert_eq!(ApphelpFreeFileAttributes(attrs), TRUE);
            assert_eq!(ApphelpFreeFileAttributes(attrs), FALSE);
            assert_eq!(
                ApphelpGetFileAttributes(p_missing.as_ptr(), &mut attrs, &mut count),
                FALSE
            );

            // Unaligned output WORD for SdbGetFileImageType & SdbGetFileImageTypeEx
            let mut raw_ty = [0xCCu8; 4];
            let out = raw_ty.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SdbGetFileImageType(p_amd64.as_ptr(), out), TRUE);
            assert_eq!(out.read_unaligned(), 0x8664);
            assert_eq!((raw_ty[0], raw_ty[3]), (0xCC, 0xCC));

            assert_eq!(SdbGetFileImageType(p_i386.as_ptr(), out), TRUE);
            assert_eq!(out.read_unaligned(), 0x014C);

            // Mapped view overrides bytes while still validating guest file presence/non-empty
            assert_eq!(
                SdbGetFileImageTypeEx(
                    p_amd64.as_ptr(),
                    pe_arm64.as_ptr().cast(),
                    pe_arm64.len(),
                    out
                ),
                TRUE
            );
            assert_eq!(out.read_unaligned(), 0xAA64);

            // Non-PE, empty, missing, and NULL out all fail cleanly and zero *out
            assert_eq!(SdbGetFileImageType(p_notpe.as_ptr(), out), FALSE);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(SdbGetFileImageType(p_empty.as_ptr(), out), FALSE);
            assert_eq!(SdbGetFileImageType(p_missing.as_ptr(), out), FALSE);
            assert_eq!(
                SdbGetFileImageType(p_amd64.as_ptr(), std::ptr::null_mut()),
                FALSE
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn string_helpers_url_escape_and_load_string_match_retail_semantics() {
        unsafe {
            // SdbStringDuplicate
            assert!(SdbStringDuplicate(std::ptr::null()).is_null());
            let mut unaligned_src = vec![0xAAu8];
            unaligned_src.extend_from_slice(&wide_bytes("Hello\u{00E9}"));
            let dup = SdbStringDuplicate(unaligned_src.as_ptr().add(1).cast::<u16>());
            assert!(!dup.is_null());
            assert_eq!(read_wide_z(dup, 32), "Hello\u{00E9}");
            assert_eq!(HeapFree(GetProcessHeap(), 0, dup.cast()), TRUE);

            // SdbStringReplace (including retail empty-find/empty-replace duplicate rule)
            let src = to_wide_z("foo-bar-foo-FOO");
            let find = to_wide_z("foo");
            let rep = to_wide_z("QUUX");
            let empty = to_wide_z("");
            let replaced = SdbStringReplace(src.as_ptr(), find.as_ptr(), rep.as_ptr());
            assert_eq!(read_wide_z(replaced, 64), "QUUX-bar-QUUX-FOO");
            assert_eq!(HeapFree(GetProcessHeap(), 0, replaced.cast()), TRUE);

            let dup_empty_rep = SdbStringReplace(src.as_ptr(), find.as_ptr(), empty.as_ptr());
            assert_eq!(read_wide_z(dup_empty_rep, 64), "foo-bar-foo-FOO");
            assert_eq!(HeapFree(GetProcessHeap(), 0, dup_empty_rep.cast()), TRUE);

            let dup_null_find = SdbStringReplace(src.as_ptr(), std::ptr::null(), rep.as_ptr());
            assert_eq!(read_wide_z(dup_null_find, 64), "foo-bar-foo-FOO");
            assert_eq!(HeapFree(GetProcessHeap(), 0, dup_null_find.cast()), TRUE);
            assert!(SdbStringReplace(std::ptr::null(), find.as_ptr(), rep.as_ptr()).is_null());

            // SdbStringReplaceArray (chained replacement)
            let f1 = to_wide_z("%A%");
            let f2 = to_wide_z("MID");
            let r1 = to_wide_z("MID");
            let r2 = to_wide_z("END");
            let finds = [f1.as_ptr(), f2.as_ptr()];
            let reps = [r1.as_ptr(), r2.as_ptr()];
            let tmpl = to_wide_z("go:%A%!");
            let chained = SdbStringReplaceArray(tmpl.as_ptr(), finds.as_ptr(), reps.as_ptr(), 2);
            assert_eq!(read_wide_z(chained, 64), "go:END!");
            assert_eq!(HeapFree(GetProcessHeap(), 0, chained.cast()), TRUE);

            let noop = SdbStringReplaceArray(tmpl.as_ptr(), finds.as_ptr(), reps.as_ptr(), 0);
            assert_eq!(read_wide_z(noop, 64), "go:%A%!");
            assert_eq!(HeapFree(GetProcessHeap(), 0, noop.cast()), TRUE);

            // SdbEscapeApphelpURL: safe chars, space->'+' with retail first-pass count, %XX, %uXXXX
            let url_in = to_wide_z("a b&c=\u{03B1}*");
            let mut cch = 2u32;
            let mut out_buf = [0u16; 32];
            // First-pass length: a(1) ' '(3) b(1) &(3) c(1) =(3) \u03B1(6) *(1) = 19 -> need 20
            assert_eq!(
                SdbEscapeApphelpURL(out_buf.as_mut_ptr(), &mut cch, url_in.as_ptr()),
                FALSE
            );
            assert_eq!(cch, 20);
            assert_eq!(
                SdbEscapeApphelpURL(out_buf.as_mut_ptr(), &mut cch, url_in.as_ptr()),
                TRUE
            );
            assert_eq!(cch, 19);
            assert_eq!(read_wide_z(out_buf.as_ptr(), 32), "a+b%26c%3D%u03B1*");

            let empty_in = to_wide_z("");
            let mut empty_cch = 1u32;
            assert_eq!(
                SdbEscapeApphelpURL(std::ptr::null_mut(), &mut empty_cch, empty_in.as_ptr()),
                TRUE
            );
            assert_eq!(empty_cch, 0);

            // SdbLoadString on in-memory PE with RT_STRING block 2 (IDs 16..=31)
            let mut pe = build_minimal_pe(0x8664, true);
            let hmod = pe.as_mut_ptr() as HMODULE;
            let mut sbuf = [0xFFFFu16; 16];
            assert_eq!(SdbLoadString(hmod, 17, sbuf.as_mut_ptr(), 16), 5);
            assert_eq!(read_wide_z(sbuf.as_ptr(), 16), "Alpha");
            assert_eq!(SdbLoadString(hmod, 19, sbuf.as_mut_ptr(), 4), 3);
            assert_eq!(read_wide_z(sbuf.as_ptr(), 16), "Com");
            let mut direct_ptr: *const u16 = std::ptr::null();
            assert_eq!(
                SdbLoadString(
                    hmod,
                    19,
                    (&mut direct_ptr as *mut *const u16).cast::<u16>(),
                    0
                ),
                7
            );
            assert!(!direct_ptr.is_null());
            assert_eq!(
                std::slice::from_raw_parts(direct_ptr, 7),
                &"Compat\u{00E9}".encode_utf16().collect::<Vec<_>>()[..]
            );
            sbuf[0] = b'Z' as u16;
            assert_eq!(SdbLoadString(hmod, 999, sbuf.as_mut_ptr(), 16), 0);
            assert_eq!(sbuf[0], 0);
            assert_eq!(SdbLoadString(hmod, 17, std::ptr::null_mut(), 16), 0);
        }
    }

    #[test]
    fn sdb_metadata_patch_bits_entry_flags_apphelp_data_and_flag_info() {
        let db_guid = guid("31415926-5358-9793-2384-626433832795");
        let exe_guid = guid("27182818-2845-9045-2353-602874713526");
        let patch_payload = [0x11u8, 0x22, 0x33, 0x44, 0x55];
        let sdb_bytes = build_rich_sdb(db_guid, exe_guid, &patch_payload);

        let pdb_h = alloc_handle();
        let hsdb_h = alloc_handle();
        {
            let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            st.pdbs
                .insert(pdb_h, PdbData::from_bytes(sdb_bytes).unwrap());
            st.hsdbs.insert(hsdb_h, HsdbContext { main_pdb: pdb_h, ..Default::default() });
        }
        let hsdb = hsdb_h as HANDLE;

        unsafe {
            let tr_db = SdbFindFirstTagRef(hsdb, TAGID_ROOT, TAG_DATABASE);
            let tr_layer = SdbFindFirstTagRef(hsdb, tr_db, TAG_LAYER);
            let tr_exe1 = SdbFindFirstTagRef(hsdb, tr_db, TAG_EXE);
            let tr_exe2 = SdbFindNextTagRef(hsdb, tr_db, tr_exe1);
            assert_ne!(tr_layer, TAGID_NULL);
            assert_ne!(tr_exe1, TAGID_NULL);
            assert_ne!(tr_exe2, TAGID_NULL);

            // SdbGetLayerName
            let layer_name = SdbGetLayerName(hsdb, tr_layer);
            assert!(!layer_name.is_null());
            assert_eq!(read_wide_z(layer_name, 32), "WIN10LAYER");
            assert!(SdbGetLayerName(NULL, tr_layer).is_null());

            // SdbGetItemFromItemRef & SdbReadPatchBits (direct TAGID + library name lookup)
            let tr_pref1 = SdbFindFirstTagRef(hsdb, tr_exe1, TAG_PATCH_REF);
            let tr_pref2 = SdbFindNextTagRef(hsdb, tr_exe1, tr_pref1);
            assert_ne!(
                SdbGetItemFromItemRef(hsdb, tr_pref1, TAG_NAME, TAG_PATCH_TAGID, TAG_PATCH),
                TAGID_NULL
            );
            assert_ne!(
                SdbGetItemFromItemRef(hsdb, tr_pref2, TAG_NAME, TAG_PATCH_TAGID, TAG_PATCH),
                TAGID_NULL
            );

            let mut psize = 2u32;
            let mut pbuf = [0u8; 8];
            assert_eq!(
                SdbReadPatchBits(hsdb, tr_pref1, pbuf.as_mut_ptr(), &mut psize),
                FALSE
            );
            assert_eq!(psize, 5);
            assert_eq!(
                SdbReadPatchBits(hsdb, tr_pref1, pbuf.as_mut_ptr().add(1), &mut psize),
                TRUE
            );
            assert_eq!(&pbuf[1..6], &patch_payload);

            let mut psize2 = 8u32;
            assert_eq!(
                SdbReadPatchBits(hsdb, tr_pref2, pbuf.as_mut_ptr(), &mut psize2),
                TRUE
            );
            assert_eq!(psize2, 3);
            assert_eq!(&pbuf[..3], &[0xDE, 0xAD, 0x42]);

            // SdbSetEntryFlags / SdbGetEntryFlags + 0x0FFF mask
            let mut got_flags = 0xFFFFu32;
            assert_eq!(SdbGetEntryFlags(&exe_guid, &mut got_flags), TRUE);
            assert_eq!(got_flags, 0);
            assert_eq!(SdbSetEntryFlags(&exe_guid, 0xF055), TRUE);
            assert_eq!(SdbGetEntryFlags(&exe_guid, &mut got_flags), TRUE);
            assert_eq!(got_flags, 0x0055);

            // SdbReadEntryInformation (40 bytes at unaligned address)
            let mut entry_raw = [0xAAu8; DBENTRYINFO_SIZE + 2];
            assert_eq!(
                SdbReadEntryInformation(hsdb, tr_exe1, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(
                SdbReadEntryInformation(hsdb, tr_exe2, entry_raw.as_mut_ptr().add(1)),
                FALSE
            );
            assert_eq!(
                SdbReadEntryInformation(hsdb, tr_exe1, entry_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(
                (entry_raw[0], entry_raw[DBENTRYINFO_SIZE + 1]),
                (0xAA, 0xAA)
            );
            let parsed_exe_id = std::ptr::read_unaligned(entry_raw.as_ptr().add(1).cast::<Guid>());
            let parsed_flags = le_u32(&entry_raw, 1 + 16).unwrap();
            let parsed_ti_data = le_u32(&entry_raw, 1 + 20).unwrap();
            let parsed_db_id =
                std::ptr::read_unaligned(entry_raw.as_ptr().add(1 + 24).cast::<Guid>());
            assert_eq!(parsed_exe_id, exe_guid);
            assert_eq!(parsed_flags, 0x0055);
            assert_ne!(parsed_ti_data, TAGID_NULL);
            assert_eq!(parsed_db_id, db_guid);

            // Clean up guest HKCU entry-flags value
            let mut key: HANDLE = NULL;
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                to_wide_z(APPCOMPAT_FLAGS_KEY).as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            ) == ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(key, to_wide_z(&format_guid_lower(exe_guid)).as_ptr());
                RegCloseKey(key);
            }

            // SdbReadApphelpData (80 bytes at unaligned address; severity == 0 rejected)
            let mut ah_raw = [0xBBu8; APPHELP_DATA_SIZE + 2];
            assert_eq!(
                SdbReadApphelpData(hsdb, tr_exe1, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(
                SdbReadApphelpData(hsdb, tr_exe2, ah_raw.as_mut_ptr().add(1)),
                FALSE
            );
            assert_eq!(
                SdbReadApphelpData(hsdb, tr_exe1, ah_raw.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!((ah_raw[0], ah_raw[APPHELP_DATA_SIZE + 1]), (0xBB, 0xBB));
            assert_eq!(le_u32(&ah_raw, 1 + 0x00), Some(7));
            assert_eq!(le_u32(&ah_raw, 1 + 0x04), Some(4));
            assert_eq!(le_u32(&ah_raw, 1 + 0x08), Some(901));
            assert_eq!(le_u32(&ah_raw, 1 + 0x18), Some(tr_exe1));
            let app_ptr = le_u64(&ah_raw, 1 + 0x10).unwrap() as LPCWSTR;
            assert_eq!(read_wide_z(app_ptr, 32), "TestApplication");

            // SdbQueryFlagInfo & SdbFreeFlagInfo
            let cmd1 = wide_bytes("cmd-one");
            let cmd2 = wide_bytes("cmd-two");
            let e1_sz = (FLAGINFO_ENTRY_HEADER_SIZE + cmd1.len()) as u32;
            let e2_sz = (FLAGINFO_ENTRY_HEADER_SIZE + cmd2.len()) as u32;
            let total = FLAGINFO_HEADER_SIZE + e1_sz as usize + e2_sz as usize;
            let heap_buf = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total).cast::<u8>();
            assert!(!heap_buf.is_null());
            let mut packed = Vec::with_capacity(total);
            packed.extend_from_slice(&(total as u32).to_le_bytes());
            packed.extend_from_slice(&2i32.to_le_bytes());
            packed.extend_from_slice(&0x0001_0000u64.to_le_bytes());
            packed.extend_from_slice(&e1_sz.to_le_bytes());
            packed.extend_from_slice(&TAG_FLAG_MASK_USER.to_le_bytes());
            packed.extend_from_slice(&cmd1);
            packed.extend_from_slice(&0x0002_0000u64.to_le_bytes());
            packed.extend_from_slice(&e2_sz.to_le_bytes());
            packed.extend_from_slice(&TAG_FLAG_MASK_KERNEL.to_le_bytes());
            packed.extend_from_slice(&cmd2);
            std::ptr::copy_nonoverlapping(packed.as_ptr(), heap_buf, total);

            let mut cmd_out: LPCWSTR = std::ptr::null();
            assert_eq!(
                SdbQueryFlagInfo(heap_buf, TAG_FLAG_MASK_KERNEL, 0x0002_0000, &mut cmd_out),
                TRUE
            );
            assert_eq!(read_wide_z(cmd_out, 32), "cmd-two");
            assert_eq!(
                SdbQueryFlagInfo(
                    heap_buf,
                    TAG_FLAG_MASK_USER,
                    0x0001_0000,
                    std::ptr::null_mut()
                ),
                TRUE
            );
            assert_eq!(
                SdbQueryFlagInfo(heap_buf, TAG_FLAG_MASK_USER, 0x9999, &mut cmd_out),
                FALSE
            );
            assert_eq!(SdbFreeFlagInfo(std::ptr::null_mut()), TRUE);
            heap_buf.cast::<u32>().write_unaligned((total - 1) as u32);
            assert_eq!(
                SdbQueryFlagInfo(heap_buf, TAG_FLAG_MASK_KERNEL, 0x0002_0000, &mut cmd_out),
                FALSE
            );
            assert_eq!(SdbFreeFlagInfo(heap_buf.cast()), TRUE);

            SdbReleaseDatabase(hsdb);
        }

        // SdbOpenApphelpDetailsDatabaseSP delegates to default AppPatch\Apphelp.sdb
        let sp_dir = std::env::temp_dir().join(format!("apphelp_retail_sp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sp_dir);
        std::fs::create_dir_all(&sp_dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\AppPatch", &sp_dir);
        unsafe {
            assert!(SdbOpenApphelpDetailsDatabaseSP().is_null());
            std::fs::write(sp_dir.join("Apphelp.sdb"), PdbData::empty().bytes).unwrap();
            let sp_pdb = SdbOpenApphelpDetailsDatabaseSP();
            assert!(!sp_pdb.is_null());
            SdbCloseDatabase(sp_pdb);
        }
        let _ = std::fs::remove_dir_all(&sp_dir);
    }
}
