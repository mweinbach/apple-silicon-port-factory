//! Historic NT4/XP/WS03 `shell32.dll` `She*` path/drive exports and
//! `#525` `RealDriveTypeFlags` replacing Wine 12 stub rows in
//! `db/wine12_exports.tsv`.
//!
//! # Primary static ABI & behavioral evidence (historical Microsoft retail MSDL)
//! Verified via read-only PE/CodeView/OMAP inspection and
//! `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex` against:
//!
//! 1. **Windows XP SP3 `shell32.dll` `6.0.2900.5512`** (`Machine=0x014c`,
//!    MSDL key `4802A111817000`,
//!    SHA-256 `7c201e812138e2b9cbc2aa94e41d5573775d893b8104833a997acc79486d9a3a`)
//!    with matching **`shell32.pdb`** (`69B3829BB6884926A5B97BF04E812C6B2`,
//!    SHA-256 `6ae82ccbe61c177451377ff520df784439fe97429cf6fc2dbaef6dd91072488a`):
//!    - `#525` `_RealDriveTypeFlags@8` (`0x000f2083`) ->
//!      `CMountPoint::GetMountPoint` (`0x0002a074`), `GetDriveTypeW`,
//!      `CMtPtLocal::GetDriveFlags` (`0x0015b706`: `0x0400` non-CDROM,
//!      `0x0140` when `<root>\autorun.inf` exists via `_IsAutorun` `0x0004e5da`),
//!      `CMountPoint::GetVolumeFlags` (`0x00063e5f`),
//!      `CMtPtLocal::_GetGVIDriveFlags` (`0x00063f1b`: `0x2000` compressible,
//!      `0x1000` root compressed, `0x0020` `max_comp > 12`, `0x0800` persistent ACLs).
//!    - `_SheGetPathOffsetW@4` (`0x000bb870`)
//!    - `_SheGetCurDrive@0` (`0x000bbc33`)
//!    - `_SheFullPathA@12` (`0x000bbcaa`) / `_SheFullPathW@12` (`0x000bbd5c`)
//!    - `_SheGetDirExW@12` (`0x000bbe14`) -> `_SheGetPathOffsetW@4`, `_SheGetEnvVarW@4` (`0x000bb846`)
//!    - `_SheShortenPathW@8` (`0x000cc06e`) / `_SheShortenPathA@8` (`0x000cc221`)
//!    - `_SheConvertPathW@12` (`0x000cc5d6`) -> `_QualifyAppName@12` (`0x000cc4d9`),
//!      `_GetPrograms@0` (`0x000cbfeb`), `GetBinaryTypeW`, `SheShortenPathW`, `CheckEscapesW`.
//!
//! 2. **Windows Server 2003 SP2 `shell32.dll` `6.0.3790.3959`** (`Machine=0x014c`,
//!    MSDL key `45D70ABB7fe000`,
//!    SHA-256 `67ac468670ece5d1376642c37aeb47b96da681ac227a14444770274dafdfaba6`)
//!    with matching **`shell32.pdb`** (`FA050881B95F4E94A5BB7E277122105E2`,
//!    SHA-256 `b63c0903929de20f5976f53c67974de975a69c4289356a991a2a52821bc20a2b`):
//!    - `#525` `_RealDriveTypeFlags@8` (`0x0010f5e7`),
//!      `_SheGetPathOffsetW@4` (`0x000dbd00`), `_SheGetCurDrive@0` (`0x000dc0c3`),
//!      `_SheFullPathA@12` (`0x000dc13a`), `_SheFullPathW@12` (`0x000dc1ec`),
//!      `_SheGetDirExW@12` (`0x000dc2a4`), `_SheShortenPathW@8` (`0x000ec485`),
//!      `_SheShortenPathA@8` (`0x000ec638`), `_SheConvertPathW@12` (`0x000ec9ed`).
//!
//! # Notes on historic quirks & omitted exports
//! - In XP SP3 / WS03 SP2 `SheFullPathA/W`, the 2-char `"X:"` branch subtracted
//!   `'A'` instead of `'A' - 1` before calling 1-based `SheGetDirA/W`; here we
//!   resolve the actual requested guest drive (`1..=26`) and fail honestly (`1`)
//!   if that drive is unmounted.
//! - In XP SP3 / WS03 SP2 `CMtPtRemote::GetDriveFlags`, bit `0x1` was returned
//!   unconditionally, which would collide with the low `DRIVE_TYPE` nibble; for
//!   WNet-mapped `DRIVE_REMOTE` guest drives we preserve `DRIVE_REMOTE` (`4`) in
//!   the low nibble and combine real volume flags without `DRIVE_SHELLOPEN`.
//! - `SHGetFreeDiskSpace` is intentionally left unwired: it is absent from XP SP3
//!   and WS03 SP2 `shell32.dll`/`shell32.pdb`, absent from Geoff Chappell's
//!   `shell32.dll` export tables (Win32s 1.30 through Windows 7), absent from
//!   retail Windows 10/11 `shell32.dll`, and absent from Windows SDK headers
//!   (which only define `SHGetDiskFreeSpace` -> `SHGetDiskFreeSpaceExA/W`).

use super::wine_paths::{
    checked_units, readable, writable, CheckEscapesW, RealDriveType, SheGetDirA, SheGetDirW,
};
use super::MAX_PATH_CHARS;
use crate::kernel32::file::{
    host_path, FindClose, FindFirstFileW, GetCurrentDirectoryW, GetFileAttributesW,
    GetFullPathNameA, GetFullPathNameW, GetVolumeInformationW, SearchPathW,
    INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::process::{GetBinaryTypeW, GetEnvironmentVariableW};
use crate::kernel32::profile::GetProfileStringW;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::ptr::{null, null_mut};

const MAX_PATH_SCAN: usize = 32_768;
const MAX_SHE_ENV_CHARS: usize = 0x400;
const MAX_SHE_ENV_PREFIX: usize = 0x103;

const DRIVE_NO_ROOT_DIR: i32 = 1;
const DRIVE_REMOTE: i32 = 4;
const DRIVE_LFN: i32 = 0x0020;
const DRIVE_AUTORUN: i32 = 0x0040;
const DRIVE_AUTOOPEN: i32 = 0x0100;
const DRIVE_SHELLOPEN: i32 = 0x0400;
const DRIVE_SECURITY: i32 = 0x0800;
const DRIVE_COMPRESSED: i32 = 0x1000;
const DRIVE_ISCOMPRESSIBLE: i32 = 0x2000;

const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
const FILE_FILE_COMPRESSION: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x0000_0800;

const FIND_DATAW_SIZE: usize = 592;
const FIND_DATAW_FILENAME_OFFSET: usize = 44;
const FIND_DATAW_ALTNAME_OFFSET: usize = 564;
const FIND_DATAW_ALTNAME_CHARS: usize = 14;

const SCS_DOS_BINARY: u32 = 1;
const SCS_WOW_BINARY: u32 = 2;

unsafe fn write_wide_z(dst: LPWSTR, units: &[u16]) -> bool {
    let needed = match units.len().checked_add(1) {
        Some(n) => n,
        None => return false,
    };
    if !writable(dst, needed) {
        return false;
    }
    for (i, &u) in units.iter().enumerate() {
        dst.add(i).write_unaligned(u);
    }
    dst.add(units.len()).write_unaligned(0u16);
    true
}

unsafe fn write_ansi_z(dst: LPSTR, bytes: &[u8]) -> bool {
    let needed = match bytes.len().checked_add(1) {
        Some(n) => n,
        None => return false,
    };
    if !writable(dst, needed) {
        return false;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    }
    dst.add(bytes.len()).write_unaligned(0u8);
    true
}

fn wide_until_nul(slice: &[u16]) -> &[u16] {
    match slice.iter().position(|&c| c == 0) {
        Some(len) => &slice[..len],
        None => slice,
    }
}

fn ansi_until_nul(slice: &[u8]) -> &[u8] {
    match slice.iter().position(|&b| b == 0) {
        Some(len) => &slice[..len],
        None => slice,
    }
}

fn path_offset_units(units: &[u16]) -> DWORD {
    if units.is_empty() {
        return u32::MAX;
    }
    if units.len() >= 2 && units[1] == b':' as u16 {
        if units.len() == 2 || units[2] == b'\\' as u16 || units[2] == b'/' as u16 {
            return 2;
        }
    }
    if units.len() >= 2 && units[0] == b'\\' as u16 && units[1] == b'\\' as u16 {
        let mut slashes = 0u32;
        for (idx, &ch) in units.iter().enumerate() {
            if ch == b'\\' as u16 || ch == b'/' as u16 {
                slashes += 1;
                if slashes == 4 {
                    return idx as DWORD;
                }
            }
        }
        if slashes == 3 {
            return units.len() as DWORD;
        }
    }
    u32::MAX
}

fn read_find_wide_field(buf: &[u8; FIND_DATAW_SIZE], offset: usize, max_chars: usize) -> Vec<u16> {
    let mut out = Vec::new();
    for i in 0..max_chars {
        let pos = offset + i * 2;
        if pos + 2 > buf.len() {
            break;
        }
        let unit = u16::from_le_bytes([buf[pos], buf[pos + 1]]);
        if unit == 0 {
            break;
        }
        out.push(unit);
    }
    out
}

fn canonical_entry_name(prefix_units: &[u16], fallback: Vec<u16>) -> Vec<u16> {
    let Ok(full) = String::from_utf16(prefix_units) else {
        return fallback;
    };
    let Ok(wanted) = String::from_utf16(&fallback) else {
        return fallback;
    };
    let Ok(host) = host_path(&full) else {
        return fallback;
    };
    let Some(parent) = host.parent() else {
        return fallback;
    };
    let Ok(entries) = parent.read_dir() else {
        return fallback;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(candidate) = name.to_str() {
            if candidate == wanted {
                return fallback;
            }
            if candidate.eq_ignore_ascii_case(&wanted) {
                return candidate.encode_utf16().collect();
            }
        }
    }
    fallback
}

unsafe fn shorten_path_units(raw: &[u16], b_short: BOOL) -> Option<Vec<u16>> {
    let stripped: Vec<u16> = raw.iter().copied().filter(|&c| c != b'"' as u16).collect();
    let lead = stripped
        .iter()
        .position(|&c| c != b' ' as u16)
        .unwrap_or(stripped.len());
    let p = &stripped[lead..];

    let off = path_offset_units(p);
    if off == u32::MAX {
        return Some(stripped);
    }
    let off = off as usize;
    let root_len = if off < p.len() { off + 1 } else { off };
    if root_len >= MAX_PATH_CHARS {
        return None;
    }

    let mut out = Vec::with_capacity(MAX_PATH_CHARS);
    out.extend_from_slice(&p[..root_len]);

    let saved = last_error();
    let mut pos = root_len;
    while pos < p.len() {
        let next_sep = p[pos..]
            .iter()
            .position(|&c| c == b'\\' as u16)
            .map(|rel| pos + rel);
        let comp_end = next_sep.unwrap_or(p.len());
        let orig_comp = &p[pos..comp_end];

        let mut replacement: Option<Vec<u16>> = None;
        if !orig_comp.is_empty() {
            let mut query = Vec::with_capacity(comp_end + 1);
            query.extend_from_slice(&p[..comp_end]);
            query.push(0);
            let mut fd = [0u8; FIND_DATAW_SIZE];
            let handle = FindFirstFileW(query.as_ptr(), fd.as_mut_ptr());
            if handle != INVALID_HANDLE_VALUE {
                FindClose(handle);
                let field = if b_short != FALSE {
                    read_find_wide_field(&fd, FIND_DATAW_ALTNAME_OFFSET, FIND_DATAW_ALTNAME_CHARS)
                } else {
                    let raw_name =
                        read_find_wide_field(&fd, FIND_DATAW_FILENAME_OFFSET, MAX_PATH_CHARS);
                    if raw_name.is_empty() {
                        raw_name
                    } else {
                        canonical_entry_name(&p[..comp_end], raw_name)
                    }
                };
                if !field.is_empty() {
                    replacement = Some(field);
                }
            }
        }

        let chosen = replacement.as_deref().unwrap_or(orig_comp);
        if out.len() + chosen.len() >= MAX_PATH_CHARS {
            set_last_error(saved);
            return None;
        }
        out.extend_from_slice(chosen);

        if let Some(sep) = next_sep {
            if out.len() + 1 >= MAX_PATH_CHARS {
                set_last_error(saved);
                return None;
            }
            out.push(b'\\' as u16);
            pos = sep + 1;
        } else {
            break;
        }
    }
    set_last_error(saved);
    Some(out)
}

unsafe fn search_path_single(name: &[u16]) -> Option<Vec<u16>> {
    if name.is_empty() || name.len() >= MAX_PATH_CHARS {
        return None;
    }
    let mut name_z = Vec::with_capacity(name.len() + 1);
    name_z.extend_from_slice(name);
    name_z.push(0);
    let mut found = [0u16; MAX_PATH_CHARS];
    let mut file_part = null_mut();
    let n = SearchPathW(
        null(),
        name_z.as_ptr(),
        null(),
        MAX_PATH_CHARS as u32,
        found.as_mut_ptr(),
        &mut file_part,
    );
    (n > 0 && (n as usize) < MAX_PATH_CHARS).then(|| found[..n as usize].to_vec())
}

unsafe fn search_path_programs(base: &[u16]) -> Option<Vec<u16>> {
    const SEC_WINDOWS: &[u16] = &[
        b'w' as u16,
        b'i' as u16,
        b'n' as u16,
        b'd' as u16,
        b'o' as u16,
        b'w' as u16,
        b's' as u16,
        0,
    ];
    const KEY_PROGRAMS: &[u16] = &[
        b'p' as u16,
        b'r' as u16,
        b'o' as u16,
        b'g' as u16,
        b'r' as u16,
        b'a' as u16,
        b'm' as u16,
        b's' as u16,
        0,
    ];
    const EMPTY: &[u16] = &[0];

    let mut prof = [0u16; MAX_PATH_CHARS];
    let len = GetProfileStringW(
        SEC_WINDOWS.as_ptr(),
        KEY_PROGRAMS.as_ptr(),
        EMPTY.as_ptr(),
        prof.as_mut_ptr(),
        MAX_PATH_CHARS as u32,
    ) as usize;
    if len == 0 {
        return None;
    }
    let raw = &prof[..len.min(MAX_PATH_CHARS - 1)];
    for ext in raw.split(|&c| c == b' ' as u16) {
        if ext.is_empty() {
            continue;
        }
        if base.len() + 1 + ext.len() >= MAX_PATH_CHARS {
            continue;
        }
        let mut cand = Vec::with_capacity(base.len() + 1 + ext.len());
        cand.extend_from_slice(base);
        cand.push(b'.' as u16);
        cand.extend_from_slice(ext);
        if let Some(hit) = search_path_single(&cand) {
            return Some(hit);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Exported `shell32.dll` APIs
// ---------------------------------------------------------------------------

/// `SHELL32.#525` (`RealDriveTypeFlags`): returns the drive type in the low
/// nibble (`0x000F`) ORed with shell drive/volume capability flags from the
/// live guest mount (`DRIVE_LFN`, `DRIVE_AUTORUN`/`DRIVE_AUTOOPEN`,
/// `DRIVE_SHELLOPEN`, `DRIVE_SECURITY`, `DRIVE_ISCOMPRESSIBLE`,
/// `DRIVE_COMPRESSED`).
pub unsafe extern "win64" fn RealDriveTypeFlags(i_drive: i32, f_ok_to_hit_net: BOOL) -> i32 {
    if !(0..26).contains(&i_drive) {
        return DRIVE_NO_ROOT_DIR;
    }
    let saved = last_error();
    let dtype = RealDriveType(i_drive, f_ok_to_hit_net);
    if dtype == DRIVE_NO_ROOT_DIR {
        set_last_error(saved);
        return DRIVE_NO_ROOT_DIR;
    }

    let letter = (b'A' + i_drive as u8) as u16;
    let root = [letter, b':' as u16, b'\\' as u16, 0];
    let mut flags = dtype;

    if dtype != DRIVE_REMOTE {
        flags |= DRIVE_SHELLOPEN;
        let mut autorun = Vec::with_capacity(16);
        autorun.extend_from_slice(&root[..3]);
        autorun.extend("autorun.inf\0".encode_utf16());
        if GetFileAttributesW(autorun.as_ptr()) != INVALID_FILE_ATTRIBUTES {
            flags |= DRIVE_AUTOOPEN | DRIVE_AUTORUN;
        }
    }

    let mut max_comp: u32 = 13;
    let mut fs_flags: u32 = 0;
    let ok = GetVolumeInformationW(
        root.as_ptr(),
        null_mut(),
        0,
        null_mut(),
        &mut max_comp,
        &mut fs_flags,
        null_mut(),
        0,
    ) != FALSE;
    if !ok {
        max_comp = 13;
        fs_flags = 0;
    }
    if fs_flags & FILE_FILE_COMPRESSION != 0 {
        flags |= DRIVE_ISCOMPRESSIBLE;
        let attr = GetFileAttributesW(root.as_ptr());
        if attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_COMPRESSED) != 0 {
            flags |= DRIVE_COMPRESSED;
        }
    }
    if max_comp > 12 {
        flags |= DRIVE_LFN;
    }
    if fs_flags & FILE_PERSISTENT_ACLS != 0 {
        flags |= DRIVE_SECURITY;
    }

    set_last_error(saved);
    flags
}

/// `SHELL32.SheGetPathOffsetW`: returns the WCHAR offset of the path component
/// following a drive (`X:`, `X:\`, `X:/` -> `2`) or UNC share prefix
/// (`\\server\share[\...]`), or `0xFFFF_FFFF` (`-1`) if not rooted.
pub unsafe extern "win64" fn SheGetPathOffsetW(path: LPCWSTR) -> DWORD {
    let Ok(units) = checked_units(path, MAX_PATH_SCAN) else {
        return u32::MAX;
    };
    if units.len() == MAX_PATH_SCAN {
        return u32::MAX;
    }
    path_offset_units(&units)
}

/// `SHELL32.SheGetCurDrive`: returns the 0-based drive index (`0 = A:` ..
/// `25 = Z:`) of the current process working directory.
pub unsafe extern "win64" fn SheGetCurDrive() -> DWORD {
    let cur = crate::path::cwd();
    if let [first, b':', ..] = cur.as_bytes() {
        if first.is_ascii_alphabetic() {
            return (first.to_ascii_uppercase() - b'A') as DWORD;
        }
    }
    let first = cur.encode_utf16().next().unwrap_or(0) as u32;
    first.wrapping_sub(b'A' as u32)
}

/// `SHELL32.SheFullPathW`: resolves `fname` into `buf` (returns `0` on success,
/// `1` on failure). Empty and drive-only (`"X:"`) inputs return the drive's
/// current directory with a trailing backslash.
pub unsafe extern "win64" fn SheFullPathW(fname: LPWSTR, buf_size: DWORD, buf: LPWSTR) -> DWORD {
    if fname.is_null() || buf.is_null() {
        return 1;
    }
    let Ok(units) = checked_units(fname, MAX_PATH_SCAN) else {
        return 1;
    };
    if units.len() == MAX_PATH_SCAN {
        return 1;
    }

    if units.is_empty() {
        let mut dir_buf = [0u16; MAX_PATH_CHARS];
        if SheGetDirW(0, dir_buf.as_mut_ptr()) != err::ERROR_SUCCESS {
            return 1;
        }
        let mut out = wide_until_nul(&dir_buf).to_vec();
        if out.len() > 3 && out.last() != Some(&(b'\\' as u16)) {
            if out.len() + 1 >= MAX_PATH_CHARS {
                return 1;
            }
            out.push(b'\\' as u16);
        }
        let cap = if buf_size == 0 {
            MAX_PATH_CHARS
        } else {
            (buf_size as usize).min(MAX_PATH_CHARS)
        };
        if out.len() + 1 > cap || !write_wide_z(buf, &out) {
            return 1;
        }
        return 0;
    }

    if units.len() == 2 && units[1] == b':' as u16 {
        if units[0] > 0x7f || !(units[0] as u8).is_ascii_alphabetic() {
            return 1;
        }
        let drive = ((units[0] as u8).to_ascii_uppercase() - b'A' + 1) as DWORD;
        let mut dir_buf = [0u16; MAX_PATH_CHARS];
        if SheGetDirW(drive, dir_buf.as_mut_ptr()) != err::ERROR_SUCCESS {
            return 1;
        }
        let mut out = wide_until_nul(&dir_buf).to_vec();
        if out.len() > 3 && out.last() != Some(&(b'\\' as u16)) {
            if out.len() + 1 >= MAX_PATH_CHARS {
                return 1;
            }
            out.push(b'\\' as u16);
        }
        let cap = if buf_size == 0 {
            MAX_PATH_CHARS
        } else {
            (buf_size as usize).min(MAX_PATH_CHARS)
        };
        if out.len() + 1 > cap || !write_wide_z(buf, &out) {
            return 1;
        }
        return 0;
    }

    if buf_size == 0 {
        return 1;
    }
    let mut src_z = units;
    src_z.push(0);
    let req = GetFullPathNameW(src_z.as_ptr(), 0, null_mut(), null_mut());
    if req == 0 || req > buf_size {
        return 1;
    }
    let mut tmp = vec![0u16; req as usize];
    let mut file_part = null_mut();
    let written = GetFullPathNameW(src_z.as_ptr(), req, tmp.as_mut_ptr(), &mut file_part);
    if written == 0 || written >= req || !write_wide_z(buf, &tmp[..written as usize]) {
        return 1;
    }
    0
}

/// `SHELL32.SheFullPathA`: ANSI counterpart of `SheFullPathW` (returns `0` on
/// success, `1` on failure).
pub unsafe extern "win64" fn SheFullPathA(fname: LPSTR, buf_size: DWORD, buf: LPSTR) -> DWORD {
    if fname.is_null() || buf.is_null() {
        return 1;
    }
    let Ok(bytes) = checked_units(fname, MAX_PATH_SCAN) else {
        return 1;
    };
    if bytes.len() == MAX_PATH_SCAN {
        return 1;
    }

    if bytes.is_empty() {
        let mut dir_buf = [0u8; MAX_PATH_CHARS];
        if SheGetDirA(0, dir_buf.as_mut_ptr()) != err::ERROR_SUCCESS {
            return 1;
        }
        let mut out = ansi_until_nul(&dir_buf).to_vec();
        if out.len() > 3 && out.last() != Some(&b'\\') {
            if out.len() + 1 >= MAX_PATH_CHARS {
                return 1;
            }
            out.push(b'\\');
        }
        let cap = if buf_size == 0 {
            MAX_PATH_CHARS
        } else {
            (buf_size as usize).min(MAX_PATH_CHARS)
        };
        if out.len() + 1 > cap || !write_ansi_z(buf, &out) {
            return 1;
        }
        return 0;
    }

    if bytes.len() == 2 && bytes[1] == b':' {
        if !bytes[0].is_ascii_alphabetic() {
            return 1;
        }
        let drive = (bytes[0].to_ascii_uppercase() - b'A' + 1) as DWORD;
        let mut dir_buf = [0u8; MAX_PATH_CHARS];
        if SheGetDirA(drive, dir_buf.as_mut_ptr()) != err::ERROR_SUCCESS {
            return 1;
        }
        let mut out = ansi_until_nul(&dir_buf).to_vec();
        if out.len() > 3 && out.last() != Some(&b'\\') {
            if out.len() + 1 >= MAX_PATH_CHARS {
                return 1;
            }
            out.push(b'\\');
        }
        let cap = if buf_size == 0 {
            MAX_PATH_CHARS
        } else {
            (buf_size as usize).min(MAX_PATH_CHARS)
        };
        if out.len() + 1 > cap || !write_ansi_z(buf, &out) {
            return 1;
        }
        return 0;
    }

    if buf_size == 0 {
        return 1;
    }
    let mut src_z = bytes;
    src_z.push(0);
    let req = GetFullPathNameA(src_z.as_ptr(), 0, null_mut(), null_mut());
    if req == 0 || req > buf_size {
        return 1;
    }
    let mut tmp = vec![0u8; req as usize];
    let mut file_part = null_mut();
    let written = GetFullPathNameA(src_z.as_ptr(), req, tmp.as_mut_ptr(), &mut file_part);
    if written == 0 || written >= req || !write_ansi_z(buf, &tmp[..written as usize]) {
        return 1;
    }
    0
}

/// `SHELL32.SheGetDirExW`: queries the current directory for the drive or UNC
/// share specified by `drive` (or the process current directory when `drive` is
/// `NULL`), consulting per-drive/UNC `=<root>` environment variables and live
/// guest CWD state without mutating the input string.
pub unsafe extern "win64" fn SheGetDirExW(
    drive: LPWSTR,
    cur_dir_len: *mut DWORD,
    cur_dir: LPWSTR,
) -> BOOL {
    if !readable(cur_dir_len, 1) || !writable(cur_dir_len, 1) {
        return FALSE;
    }
    let cap = cur_dir_len.read_unaligned() as usize;

    if drive.is_null() {
        let req = GetCurrentDirectoryW(0, null_mut());
        if req == 0 {
            return FALSE;
        }
        if (req as usize) > cap {
            cur_dir_len.write_unaligned(req);
            return TRUE;
        }
        let mut tmp = vec![0u16; req as usize];
        let written = GetCurrentDirectoryW(req, tmp.as_mut_ptr());
        if written == 0 || written >= req || !write_wide_z(cur_dir, &tmp[..written as usize]) {
            return FALSE;
        }
        cur_dir_len.write_unaligned(written);
        return TRUE;
    }

    let Ok(units) = checked_units(drive, MAX_PATH_SCAN) else {
        return FALSE;
    };
    if units.len() == MAX_PATH_SCAN {
        return FALSE;
    }
    let off = path_offset_units(&units);
    if off == u32::MAX || (off as usize) >= MAX_SHE_ENV_PREFIX {
        return FALSE;
    }
    let off = off as usize;

    let mut key = Vec::with_capacity(off + 2);
    key.push(b'=' as u16);
    key.extend_from_slice(&units[..off]);
    key.push(0);

    let saved = last_error();
    let mut env_buf = vec![0u16; MAX_SHE_ENV_CHARS];
    let env_len = GetEnvironmentVariableW(
        key.as_ptr(),
        env_buf.as_mut_ptr(),
        MAX_SHE_ENV_CHARS as u32,
    ) as usize;
    set_last_error(saved);

    let resolved: Option<Vec<u16>> = if env_len > 0 && env_len < MAX_SHE_ENV_CHARS {
        Some(env_buf[..env_len].to_vec())
    } else if off == 2
        && units[1] == b':' as u16
        && units[0] <= 0x7f
        && (units[0] as u8).is_ascii_alphabetic()
    {
        let cur = crate::path::cwd();
        let target = (units[0] as u8).to_ascii_uppercase();
        match cur.as_bytes() {
            [first, b':', ..] if first.to_ascii_uppercase() == target => {
                Some(cur.encode_utf16().collect())
            }
            _ => None,
        }
    } else {
        None
    };

    if let Some(val) = resolved {
        if val.len() + 1 > cap {
            cur_dir_len.write_unaligned((val.len() + 1) as DWORD);
            return FALSE;
        }
        return write_wide_z(cur_dir, &val) as BOOL;
    }

    let mut fallback = Vec::with_capacity(off + 1);
    fallback.extend_from_slice(&units[..off]);
    fallback.push(b'\\' as u16);
    if fallback.len() + 1 > cap {
        return FALSE;
    }
    write_wide_z(cur_dir, &fallback) as BOOL
}

/// `SHELL32.SheShortenPathW`: strips double quotes in-place and walks each path
/// component via `FindFirstFileW`, substituting `cAlternateFileName` when
/// `b_short != FALSE` or canonical `cFileName` when `b_short == FALSE`.
pub unsafe extern "win64" fn SheShortenPathW(path: LPWSTR, b_short: BOOL) -> BOOL {
    let Ok(units) = checked_units(path, MAX_PATH_SCAN) else {
        return FALSE;
    };
    if units.len() == MAX_PATH_SCAN {
        return FALSE;
    }
    let Some(out) = shorten_path_units(&units, b_short) else {
        return FALSE;
    };
    write_wide_z(path, &out) as BOOL
}

/// `SHELL32.SheShortenPathA`: ANSI wrapper around `SheShortenPathW`.
pub unsafe extern "win64" fn SheShortenPathA(path: LPSTR, b_short: BOOL) -> BOOL {
    let Ok(bytes) = checked_units(path, MAX_PATH_CHARS) else {
        return FALSE;
    };
    if bytes.len() == MAX_PATH_CHARS {
        return FALSE;
    }
    let Ok(wide) = mb_to_wide(0, 0, &bytes) else {
        return FALSE;
    };
    let Some(out_wide) = shorten_path_units(&wide, b_short) else {
        return FALSE;
    };
    let Ok((out_bytes, _)) = wide_to_mb(0, 0, &out_wide, None) else {
        return FALSE;
    };
    if out_bytes.len() >= MAX_PATH_CHARS {
        return FALSE;
    }
    write_ansi_z(path, &out_bytes) as BOOL
}

/// `SHELL32.SheConvertPathW`: qualifies the leading executable token in `app`
/// (up to `cch_app` WCHARs), checks `GetBinaryTypeW`, shortens `app` (and
/// optional `file_name`) for DOS/16-bit WOW or non-PE targets, re-escapes `app`
/// via `CheckEscapesW`, and reattaches any command-line tail. Returns `TRUE` if
/// shortening was performed and the final command line fit in `cch_app`.
pub unsafe extern "win64" fn SheConvertPathW(
    app: LPWSTR,
    file_name: LPWSTR,
    cch_app: UINT,
) -> BOOL {
    let cap = cch_app as usize;
    if app.is_null() || cap == 0 {
        return FALSE;
    }
    let Ok(orig) = checked_units(app, cap) else {
        return FALSE;
    };
    if orig.len() == cap {
        return FALSE;
    }

    let mut app_part = Vec::new();
    let mut in_quotes = false;
    let mut stop_idx = orig.len();
    for (idx, &ch) in orig.iter().enumerate() {
        if ch == b' ' as u16 && !in_quotes {
            stop_idx = idx;
            break;
        }
        if ch == b'"' as u16 {
            in_quotes = !in_quotes;
        } else {
            app_part.push(ch);
        }
    }
    let tail = &orig[stop_idx..];

    let saved = last_error();
    let qualified = if path_offset_units(&app_part) != u32::MAX {
        Some(app_part)
    } else if app_part.is_empty() || app_part.len() >= MAX_PATH_CHARS {
        None
    } else if app_part.contains(&(b'.' as u16)) {
        search_path_single(&app_part)
    } else {
        search_path_programs(&app_part)
    };

    let Some(mut app_path) = qualified else {
        set_last_error(saved);
        return FALSE;
    };

    let mut app_z = Vec::with_capacity(app_path.len() + 1);
    app_z.extend_from_slice(&app_path);
    app_z.push(0);
    let mut bin_type: u32 = 0;
    let got_type = GetBinaryTypeW(app_z.as_ptr(), &mut bin_type) != FALSE;

    let mut converted = FALSE;
    if !got_type || bin_type == SCS_DOS_BINARY || bin_type == SCS_WOW_BINARY {
        if let Some(shortened) = shorten_path_units(&app_path, TRUE) {
            app_path = shortened;
        }
        if !file_name.is_null() {
            let _ = SheShortenPathW(file_name, TRUE);
        }
        converted = TRUE;
    }
    set_last_error(saved);

    if app_path.len() >= cap {
        let take = cap - 1;
        let _ = write_wide_z(app, &app_path[..take]);
        return FALSE;
    }

    let mut staged = vec![0u16; cap];
    staged[..app_path.len()].copy_from_slice(&app_path);
    let escaped_len = CheckEscapesW(staged.as_mut_ptr(), cap as DWORD) as usize;
    let rem = cap.saturating_sub(escaped_len);
    if tail.len() + 1 <= rem {
        staged[escaped_len..escaped_len + tail.len()].copy_from_slice(tail);
        let total = escaped_len + tail.len();
        if !write_wide_z(app, &staged[..total]) {
            return FALSE;
        }
        converted
    } else {
        let take = rem.saturating_sub(1);
        if take > 0 {
            staged[escaped_len..escaped_len + take].copy_from_slice(&tail[..take]);
        }
        let total = escaped_len + take;
        let _ = write_wide_z(app, &staged[..total]);
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::SetCurrentDirectoryW;
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::strings::to_wide_z;
    use std::fs;

    struct CwdGuard(String);
    impl CwdGuard {
        fn capture() -> Self {
            Self(crate::path::cwd())
        }
    }
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            crate::path::set_cwd(&self.0);
        }
    }

    fn minimal_pe64_bytes() -> Vec<u8> {
        let mut img = vec![0u8; 256];
        img[0..2].copy_from_slice(b"MZ");
        img[60..64].copy_from_slice(&64u32.to_le_bytes()); // e_lfanew = 64
        img[64..68].copy_from_slice(b"PE\0\0");
        img[68..70].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
        img[70..72].copy_from_slice(&0u16.to_le_bytes()); // 0 sections
        img[84..86].copy_from_slice(&112u16.to_le_bytes()); // SizeOfOptionalHeader
        img[86..88].copy_from_slice(&0x0002u16.to_le_bytes()); // EXECUTABLE_IMAGE
        img[88..90].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        img[120..124].copy_from_slice(&4096u32.to_le_bytes()); // SectionAlignment
        img[144..148].copy_from_slice(&4096u32.to_le_bytes()); // SizeOfImage
        img
    }

    #[test]
    fn path_offset_matches_drive_unc_and_invalid_forms() {
        unsafe {
            assert_eq!(SheGetPathOffsetW(null()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z("").as_ptr()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z("C:").as_ptr()), 2);
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"C:\").as_ptr()), 2);
            assert_eq!(SheGetPathOffsetW(to_wide_z("C:/dir/file").as_ptr()), 2);
            assert_eq!(SheGetPathOffsetW(to_wide_z("C:relative.txt").as_ptr()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"\\srv\share").as_ptr()), 11);
            assert_eq!(
                SheGetPathOffsetW(to_wide_z(r"\\srv\share\dir\f.txt").as_ptr()),
                11
            );
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"\\srv/share/dir").as_ptr()), 11);
            assert_eq!(SheGetPathOffsetW(to_wide_z("//srv/share/dir").as_ptr()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"\\srv").as_ptr()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"\\").as_ptr()), u32::MAX);
            assert_eq!(SheGetPathOffsetW(to_wide_z(r"sub\file").as_ptr()), u32::MAX);

            // Unaligned UTF-16 input pointer.
            let wide = to_wide_z(r"\\host\vol\a");
            let mut odd = vec![0xeeu8];
            odd.extend(wide.into_iter().flat_map(u16::to_le_bytes));
            assert_eq!(SheGetPathOffsetW(odd.as_ptr().add(1).cast()), 10);
        }
    }

    #[test]
    fn real_drive_type_flags_reflects_guest_drive_and_autorun() {
        let mount = super::super::wine_dialog::testing::Mount::new();
        let _drive = crate::path::tests::scoped_mount_for_test("J:", &mount.root);
        unsafe {
            assert_eq!(RealDriveTypeFlags(-1, FALSE), DRIVE_NO_ROOT_DIR);
            assert_eq!(RealDriveTypeFlags(26, TRUE), DRIVE_NO_ROOT_DIR);
            assert_eq!(RealDriveTypeFlags(1, FALSE), DRIVE_NO_ROOT_DIR); // B: unmounted

            set_last_error(0x4321);
            let base = RealDriveTypeFlags(9, FALSE); // J:
            assert_eq!(last_error(), 0x4321);
            assert_eq!(base & 0x000F, 3); // DRIVE_FIXED
            assert_eq!(base, 3 | DRIVE_SHELLOPEN | DRIVE_LFN | DRIVE_SECURITY);
            assert_eq!(base & (DRIVE_AUTORUN | DRIVE_AUTOOPEN), 0);

            fs::write(mount.root.join("autorun.inf"), b"[autorun]\r\n").unwrap();
            let with_auto = RealDriveTypeFlags(9, TRUE);
            assert_eq!(
                with_auto,
                3 | DRIVE_SHELLOPEN | DRIVE_LFN | DRIVE_SECURITY | DRIVE_AUTOOPEN | DRIVE_AUTORUN
            );
        }
    }

    #[test]
    fn cur_drive_full_path_and_get_dir_ex_use_guest_drives_and_env() {
        let _cwd = CwdGuard::capture();
        let mount = super::super::wine_dialog::testing::Mount::new();
        let _drive = crate::path::tests::scoped_mount_for_test("J:", &mount.root);
        fs::create_dir_all(mount.root.join("SubDir")).unwrap();

        unsafe {
            assert_eq!(SetCurrentDirectoryW(to_wide_z(r"J:\SubDir").as_ptr()), TRUE);
            assert_eq!(SheGetCurDrive(), 9);

            // SheFullPathW: empty, drive-only, relative, unmounted, short buffer, unaligned.
            let mut raw_w = vec![0xaau8; MAX_PATH_CHARS * 2 + 2];
            let out_w: LPWSTR = raw_w.as_mut_ptr().add(1).cast();
            assert_eq!(
                SheFullPathW(to_wide_z("").as_mut_ptr(), MAX_PATH_CHARS as u32, out_w),
                0
            );
            assert_eq!(crate::strings::from_wide(out_w), r"J:\SubDir\");

            assert_eq!(
                SheFullPathW(to_wide_z("j:").as_mut_ptr(), MAX_PATH_CHARS as u32, out_w),
                0
            );
            assert_eq!(crate::strings::from_wide(out_w), r"J:\SubDir\");

            assert_eq!(
                SheFullPathW(
                    to_wide_z("leaf.dat").as_mut_ptr(),
                    MAX_PATH_CHARS as u32,
                    out_w
                ),
                0
            );
            assert_eq!(crate::strings::from_wide(out_w), r"J:\SubDir\leaf.dat");

            assert_eq!(
                SheFullPathW(to_wide_z("B:").as_mut_ptr(), MAX_PATH_CHARS as u32, out_w),
                1
            );
            assert_eq!(SheFullPathW(to_wide_z("leaf.dat").as_mut_ptr(), 4, out_w), 1);

            // SheFullPathA: empty, drive-only, relative, unmounted.
            let mut out_a = [0u8; MAX_PATH_CHARS];
            assert_eq!(
                SheFullPathA(
                    b"\0".as_ptr().cast_mut(),
                    MAX_PATH_CHARS as u32,
                    out_a.as_mut_ptr()
                ),
                0
            );
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), r"J:\SubDir\");

            assert_eq!(
                SheFullPathA(
                    b"j:\0".as_ptr().cast_mut(),
                    MAX_PATH_CHARS as u32,
                    out_a.as_mut_ptr()
                ),
                0
            );
            assert_eq!(crate::strings::from_ansi(out_a.as_ptr()), r"J:\SubDir\");

            assert_eq!(
                SheFullPathA(
                    b"item.bin\0".as_ptr().cast_mut(),
                    MAX_PATH_CHARS as u32,
                    out_a.as_mut_ptr()
                ),
                0
            );
            assert_eq!(
                crate::strings::from_ansi(out_a.as_ptr()),
                r"J:\SubDir\item.bin"
            );
            assert_eq!(
                SheFullPathA(
                    b"B:\0".as_ptr().cast_mut(),
                    MAX_PATH_CHARS as u32,
                    out_a.as_mut_ptr()
                ),
                1
            );

            // SheGetDirExW: NULL drive (query + full), live drive, env UNC, fallback UNC.
            let mut len_bytes = [0u8; 6];
            let len_ptr: *mut DWORD = len_bytes.as_mut_ptr().add(1).cast();
            len_ptr.write_unaligned(3);
            assert_eq!(SheGetDirExW(null_mut(), len_ptr, out_w), TRUE);
            assert_eq!(len_ptr.read_unaligned(), 10); // "J:\\SubDir" + NUL

            len_ptr.write_unaligned(MAX_PATH_CHARS as u32);
            assert_eq!(SheGetDirExW(null_mut(), len_ptr, out_w), TRUE);
            assert_eq!(len_ptr.read_unaligned(), 9);
            assert_eq!(crate::strings::from_wide(out_w), r"J:\SubDir");

            len_ptr.write_unaligned(MAX_PATH_CHARS as u32);
            assert_eq!(
                SheGetDirExW(to_wide_z(r"J:\anything").as_mut_ptr(), len_ptr, out_w),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out_w), r"J:\SubDir");

            let unc_key = to_wide_z(r"=\\srv\share");
            let unc_val = to_wide_z(r"\\srv\share\Work");
            assert_eq!(
                SetEnvironmentVariableW(unc_key.as_ptr(), unc_val.as_ptr()),
                TRUE
            );
            len_ptr.write_unaligned(4);
            assert_eq!(
                SheGetDirExW(to_wide_z(r"\\srv\share\other").as_mut_ptr(), len_ptr, out_w),
                FALSE
            );
            assert_eq!(len_ptr.read_unaligned(), 17); // "\\\\srv\\share\\Work" + NUL

            len_ptr.write_unaligned(MAX_PATH_CHARS as u32);
            assert_eq!(
                SheGetDirExW(to_wide_z(r"\\srv\share\other").as_mut_ptr(), len_ptr, out_w),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out_w), r"\\srv\share\Work");
            SetEnvironmentVariableW(unc_key.as_ptr(), null());

            len_ptr.write_unaligned(MAX_PATH_CHARS as u32);
            assert_eq!(
                SheGetDirExW(to_wide_z(r"\\srv\plain\sub").as_mut_ptr(), len_ptr, out_w),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out_w), r"\\srv\plain\");

            assert_eq!(
                SheGetDirExW(to_wide_z(r"rel\path").as_mut_ptr(), len_ptr, out_w),
                FALSE
            );
        }
    }

    #[test]
    fn shorten_path_and_convert_path_handle_guest_files_and_binary_types() {
        let _cwd = CwdGuard::capture();
        let mount = super::super::wine_dialog::testing::Mount::new();
        let _drive = crate::path::tests::scoped_mount_for_test("J:", &mount.root);
        let dir = mount.root.join("Mixed Case");
        fs::create_dir_all(&dir).unwrap();

        let mut dos_bytes = vec![0u8; 64];
        dos_bytes[0..2].copy_from_slice(b"MZ");
        fs::write(dir.join("LegacyApp.com"), &dos_bytes).unwrap();
        fs::write(dir.join("ModernApp.exe"), minimal_pe64_bytes()).unwrap();
        fs::write(dir.join("Note File.txt"), b"hello").unwrap();

        unsafe {
            // SheShortenPathW (b_short = FALSE expands stored case, strips quotes).
            let mut wbuf = [0u16; MAX_PATH_CHARS];
            let src = to_wide_z(r#""J:\mixed case\note file.txt""#);
            wbuf[..src.len()].copy_from_slice(&src);
            assert_eq!(SheShortenPathW(wbuf.as_mut_ptr(), FALSE), TRUE);
            assert_eq!(
                crate::strings::from_wide(wbuf.as_ptr()),
                r"J:\Mixed Case\Note File.txt"
            );

            // SheShortenPathW (b_short = TRUE strips quotes and keeps valid path).
            wbuf[..src.len()].copy_from_slice(&src);
            assert_eq!(SheShortenPathW(wbuf.as_mut_ptr(), TRUE), TRUE);
            assert!(!crate::strings::from_wide(wbuf.as_ptr()).contains('"'));

            // Relative path strips quotes and returns TRUE.
            let rel = to_wide_z(r#""rel\doc.txt""#);
            wbuf[..rel.len()].copy_from_slice(&rel);
            assert_eq!(SheShortenPathW(wbuf.as_mut_ptr(), TRUE), TRUE);
            assert_eq!(crate::strings::from_wide(wbuf.as_ptr()), r"rel\doc.txt");

            // SheShortenPathA roundtrip.
            let mut abuf = [0u8; MAX_PATH_CHARS];
            let asrc = br#""J:\mixed case\note file.txt""#;
            abuf[..asrc.len()].copy_from_slice(asrc);
            abuf[asrc.len()] = 0;
            assert_eq!(SheShortenPathA(abuf.as_mut_ptr(), FALSE), TRUE);
            assert_eq!(
                crate::strings::from_ansi(abuf.as_ptr()),
                r"J:\Mixed Case\Note File.txt"
            );

            // SheConvertPathW on DOS binary -> TRUE, quotes app, preserves args, shortens file_name.
            let mut cmd = [0u16; MAX_PATH_CHARS];
            let cmd_src = to_wide_z(r#""J:\Mixed Case\LegacyApp.com" /arg1"#);
            cmd[..cmd_src.len()].copy_from_slice(&cmd_src);
            let mut arg_file = [0u16; MAX_PATH_CHARS];
            let arg_src = to_wide_z(r#""J:\Mixed Case\Note File.txt""#);
            arg_file[..arg_src.len()].copy_from_slice(&arg_src);
            assert_eq!(
                SheConvertPathW(
                    cmd.as_mut_ptr(),
                    arg_file.as_mut_ptr(),
                    MAX_PATH_CHARS as u32
                ),
                TRUE
            );
            assert_eq!(
                crate::strings::from_wide(cmd.as_ptr()),
                r#""J:\Mixed Case\LegacyApp.com" /arg1"#
            );
            assert_eq!(
                crate::strings::from_wide(arg_file.as_ptr()),
                r"J:\Mixed Case\Note File.txt"
            );

            // SheConvertPathW on 64-bit PE -> FALSE, does NOT touch file_name.
            let pe_src = to_wide_z(r#""J:\Mixed Case\ModernApp.exe" --flag"#);
            cmd[..pe_src.len()].copy_from_slice(&pe_src);
            arg_file[..arg_src.len()].copy_from_slice(&arg_src);
            assert_eq!(
                SheConvertPathW(
                    cmd.as_mut_ptr(),
                    arg_file.as_mut_ptr(),
                    MAX_PATH_CHARS as u32
                ),
                FALSE
            );
            assert_eq!(
                crate::strings::from_wide(cmd.as_ptr()),
                r#""J:\Mixed Case\ModernApp.exe" --flag"#
            );
            assert_eq!(
                crate::strings::from_wide(arg_file.as_ptr()),
                r#""J:\Mixed Case\Note File.txt""#
            );

            // Bare app name qualified through SearchPathW (CWD) and re-escaped.
            assert_eq!(
                SetCurrentDirectoryW(to_wide_z(r"J:\Mixed Case").as_ptr()),
                TRUE
            );
            let bare_src = to_wide_z("LegacyApp.com /go");
            cmd[..bare_src.len()].copy_from_slice(&bare_src);
            assert_eq!(
                SheConvertPathW(cmd.as_mut_ptr(), null_mut(), MAX_PATH_CHARS as u32),
                TRUE
            );
            assert_eq!(
                crate::strings::from_wide(cmd.as_ptr()),
                r#""J:\Mixed Case\LegacyApp.com" /go"#
            );

            // Unqualified missing app -> FALSE, preserves original command line.
            let miss = to_wide_z("no_such_app_she98.exe /x");
            cmd[..miss.len()].copy_from_slice(&miss);
            assert_eq!(
                SheConvertPathW(cmd.as_mut_ptr(), null_mut(), MAX_PATH_CHARS as u32),
                FALSE
            );
            assert_eq!(
                crate::strings::from_wide(cmd.as_ptr()),
                "no_such_app_she98.exe /x"
            );

            // Buffer overflow on tail reattachment -> FALSE.
            cmd[..cmd_src.len()].copy_from_slice(&cmd_src);
            assert_eq!(SheConvertPathW(cmd.as_mut_ptr(), null_mut(), 30), FALSE);
        }
    }
}
