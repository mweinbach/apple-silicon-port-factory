//! SetupAPI GUID, path, window centering, image version, group order list,
//! and guest-file timestamp utilities.
//! Contracts adapted from ReactOS `dll/win32/setupapi/{misc.c,install.c}` and
//! `sdk/include/psdk/setupapi.h` (LGPL-2.1-or-later), MinGW-w64
//! `lib32/setupapi.def`, and Windows SetupAPI wide-string utility conventions.

use super::*;
use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW};
use crate::kernel32::file::{
    CreateDirectoryW, CreateFileW, GetFileAttributesW, GetFileTime, SetFileTime,
};
use crate::kernel32::threads::CloseHandle;
use crate::misc::version::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use crate::teb::last_error;
use crate::user32::{
    window::{ClientToScreen, GetClientRect, GetWindow, GetWindowRect, MoveWindow},
    POINT, RECT,
};
use std::ptr::{self, null, null_mut};

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_CANNOT_MAKE: u32 = 82;
const RPC_S_INVALID_STRING_UUID: u32 = 1705;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const GW_OWNER: u32 = 4;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_BINARY: u32 = 3;
const SPSVCINST_TAGTOFRONT: u32 = 0x0000_0001;

fn parse_hex_nibble(unit: u16) -> Option<u8> {
    match unit {
        0x30..=0x39 => Some((unit - 0x30) as u8),
        0x41..=0x46 => Some((unit - 0x41 + 10) as u8),
        0x61..=0x66 => Some((unit - 0x61 + 10) as u8),
        _ => None,
    }
}

fn parse_hex_u32(units: &[u16]) -> Option<u32> {
    let mut out = 0u32;
    for &u in units {
        out = (out << 4) | u32::from(parse_hex_nibble(u)?);
    }
    Some(out)
}

fn parse_hex_byte(units: &[u16]) -> Option<u8> {
    Some((parse_hex_nibble(units[0])? << 4) | parse_hex_nibble(units[1])?)
}

pub unsafe extern "win64" fn pSetupGuidFromString(src: LPCWSTR, out: *mut GUID) -> u32 {
    if src.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut units = [0u16; 39];
    for (i, slot) in units.iter_mut().enumerate() {
        let u = ptr::read_unaligned(src.add(i));
        *slot = u;
        if u == 0 {
            if i != 38 {
                return RPC_S_INVALID_STRING_UUID;
            }
            break;
        }
    }
    if units[38] != 0
        || units[0] != b'{' as u16
        || units[9] != b'-' as u16
        || units[14] != b'-' as u16
        || units[19] != b'-' as u16
        || units[24] != b'-' as u16
        || units[37] != b'}' as u16
    {
        return RPC_S_INVALID_STRING_UUID;
    }
    let (Some(d1), Some(d2), Some(d3)) = (
        parse_hex_u32(&units[1..9]),
        parse_hex_u32(&units[10..14]),
        parse_hex_u32(&units[15..19]),
    ) else {
        return RPC_S_INVALID_STRING_UUID;
    };
    let mut d4 = [0u8; 8];
    let offsets = [20usize, 22, 25, 27, 29, 31, 33, 35];
    for (i, &off) in offsets.iter().enumerate() {
        let Some(b) = parse_hex_byte(&units[off..off + 2]) else {
            return RPC_S_INVALID_STRING_UUID;
        };
        d4[i] = b;
    }
    ptr::write_unaligned(
        out,
        GUID {
            data1: d1,
            data2: d2 as u16,
            data3: d3 as u16,
            data4: d4,
        },
    );
    0
}

pub unsafe extern "win64" fn pSetupStringFromGuid(
    guid: *const GUID,
    out: LPWSTR,
    out_len: u32,
) -> u32 {
    if guid.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if out_len < 39 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let g = ptr::read_unaligned(guid);
    let formatted = format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}\0",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    );
    for (i, ch) in formatted.encode_utf16().enumerate() {
        ptr::write_unaligned(out.add(i), ch);
    }
    0
}

pub unsafe extern "win64" fn pSetupIsGuidNull(guid: *const GUID) -> BOOL {
    if guid.is_null() {
        return FALSE;
    }
    let g = ptr::read_unaligned(guid);
    (g.data1 == 0 && g.data2 == 0 && g.data3 == 0 && g.data4 == [0; 8]) as BOOL
}

unsafe fn read_wide_units_bounded(p: LPCWSTR, max_units: usize) -> Vec<u16> {
    let mut out = Vec::new();
    for i in 0..max_units {
        let u = ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        out.push(u);
    }
    out
}

unsafe fn read_wide_units(p: LPCWSTR) -> Vec<u16> {
    let mut out = Vec::new();
    let mut i = 0usize;
    loop {
        let u = ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        out.push(u);
        i += 1;
    }
    out
}

pub unsafe extern "win64" fn ConcatenatePaths(
    target: LPWSTR,
    path: LPCWSTR,
    target_buf_size: u32,
    required_size: *mut u32,
) -> BOOL {
    if target.is_null() || path.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut lhs = if target_buf_size == 0 {
        Vec::new()
    } else {
        read_wide_units_bounded(target, target_buf_size as usize)
    };
    let rhs_full = read_wide_units(path);

    let mut joined = Vec::with_capacity(lhs.len() + rhs_full.len() + 2);
    if lhs.is_empty() {
        joined.extend_from_slice(&rhs_full);
    } else if rhs_full.is_empty() {
        joined.extend_from_slice(&lhs);
    } else {
        while lhs.last() == Some(&(b'\\' as u16)) {
            lhs.pop();
        }
        let rhs = rhs_full
            .iter()
            .position(|&u| u != b'\\' as u16)
            .map_or(&[][..], |idx| &rhs_full[idx..]);
        joined.extend_from_slice(&lhs);
        joined.push(b'\\' as u16);
        joined.extend_from_slice(rhs);
    }

    let needed = joined.len() + 1;
    if !required_size.is_null() {
        ptr::write_unaligned(required_size, needed as u32);
    }
    if needed > target_buf_size as usize {
        set_err(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    for (i, &u) in joined.iter().enumerate() {
        ptr::write_unaligned(target.add(i), u);
    }
    ptr::write_unaligned(target.add(joined.len()), 0);
    TRUE
}

pub unsafe extern "win64" fn MyGetFileTitle(file_path: LPCWSTR) -> LPCWSTR {
    if file_path.is_null() {
        return null();
    }
    let mut title = file_path;
    let mut cur = file_path;
    loop {
        let u = ptr::read_unaligned(cur);
        if u == 0 {
            break;
        }
        if u == b'\\' as u16 || u == b'/' as u16 || u == b':' as u16 {
            title = cur.add(1);
        }
        cur = cur.add(1);
    }
    title
}

pub unsafe extern "win64" fn GetSetFileTimestamp(
    file_name: LPCWSTR,
    create_time: *mut FILETIME,
    access_time: *mut FILETIME,
    write_time: *mut FILETIME,
    set_file_time: u8,
) -> u32 {
    if file_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let access = if set_file_time != 0 {
        FILE_WRITE_ATTRIBUTES
    } else {
        GENERIC_READ
    };
    let handle = CreateFileW(
        file_name,
        access,
        FILE_SHARE_ALL,
        null_mut(),
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return last_error();
    }
    let ok = if set_file_time != 0 {
        SetFileTime(handle, create_time, access_time, write_time)
    } else {
        GetFileTime(handle, create_time, access_time, write_time)
    };
    let err = if ok != FALSE { 0 } else { last_error() };
    CloseHandle(handle);
    err
}

/// Center `hwnd` over its owner window's client area (`GW_OWNER`).
/// Adapted from ReactOS `dll/win32/setupapi/misc.c::pSetupCenterWindowRelativeToParent`.
pub unsafe extern "win64" fn CenterWindowRelativeToParent(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let owner = GetWindow(hwnd, GW_OWNER);
    if owner.is_null() {
        return;
    }
    let mut origin = POINT { x: 0, y: 0 };
    let mut rc_win = RECT::default();
    let mut rc_owner = RECT::default();
    if ClientToScreen(owner, &mut origin) == FALSE
        || GetWindowRect(hwnd, &mut rc_win) == FALSE
        || GetClientRect(owner, &mut rc_owner) == FALSE
    {
        return;
    }
    let w = rc_win.right.saturating_sub(rc_win.left);
    let h = rc_win.bottom.saturating_sub(rc_win.top);
    let ow = rc_owner.right.saturating_sub(rc_owner.left);
    let oh = rc_owner.bottom.saturating_sub(rc_owner.top);
    let pos_x = (ow - w) / 2 + origin.x;
    let pos_y = (oh - h) / 2 + origin.y;
    let _ = MoveWindow(hwnd, pos_x, pos_y, w, h, FALSE);
}

/// Extract 64-bit `VS_FIXEDFILEINFO` file version (`dwFileVersionMS:LS`) and
/// primary `\VarFileInfo\Translation` language ID from a guest PE image.
/// Adapted from ReactOS `dll/win32/setupapi/misc.c::pSetupGetVersionInfoFromImage`.
pub unsafe extern "win64" fn GetVersionInfoFromImage(
    file_name: LPCWSTR,
    file_version: *mut u64,
    version_lang_id: *mut u16,
) -> BOOL {
    if file_name.is_null()
        || !cfgmgr::accessible(file_version as usize, 8, true)
        || !cfgmgr::accessible(version_lang_id as usize, 2, true)
    {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut handle = 0u32;
    let size = GetFileVersionInfoSizeW(file_name, &mut handle);
    if size == 0 {
        return FALSE;
    }
    let mut info = vec![0u8; size as usize];
    if GetFileVersionInfoW(file_name, 0, size, info.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    let root = crate::strings::to_wide_z("\\");
    let mut fixed_ptr: *mut u8 = null_mut();
    let mut fixed_len = 0u32;
    if VerQueryValueW(
        info.as_ptr(),
        root.as_ptr(),
        &mut fixed_ptr,
        &mut fixed_len,
    ) == FALSE
        || fixed_ptr.is_null()
        || fixed_len < 16
    {
        return FALSE;
    }
    let ms = ptr::read_unaligned(fixed_ptr.add(8) as *const u32);
    let ls = ptr::read_unaligned(fixed_ptr.add(12) as *const u32);
    ptr::write_unaligned(file_version, (u64::from(ms) << 32) | u64::from(ls));

    let trans = crate::strings::to_wide_z(r"\VarFileInfo\Translation");
    let mut trans_ptr: *mut u8 = null_mut();
    let mut trans_len = 0u32;
    let lang = if VerQueryValueW(
        info.as_ptr(),
        trans.as_ptr(),
        &mut trans_ptr,
        &mut trans_len,
    ) != FALSE
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        ptr::read_unaligned(trans_ptr as *const u16)
    } else {
        0
    };
    ptr::write_unaligned(version_lang_id, lang);
    TRUE
}

/// Ensure all parent directories of `full_filespec` exist inside the guest VFS,
/// stripping the trailing filename component after the last path separator.
/// Returns `ERROR_SUCCESS` (`0`) or a Win32 error code.
pub unsafe extern "win64" fn pSetupMakeSurePathExists(full_filespec: LPCWSTR) -> u32 {
    if full_filespec.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let units = read_wide_units(full_filespec);
    if units.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(raw) = String::from_utf16(&units) else {
        return ERROR_INVALID_PARAMETER;
    };
    let normalized = raw.replace('/', "\\");
    let Some(sep) = normalized.rfind('\\') else {
        // Bare filename with no directory prefix requires no directory creation.
        return 0;
    };
    let parent = &normalized[..sep];
    if parent.is_empty() || (parent.len() == 2 && parent.as_bytes()[1] == b':') {
        return 0;
    }

    // Build progressive directory prefixes starting after drive root (e.g. `C:\`) or leading `\`.
    let bytes = parent.as_bytes();
    let mut pos = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\" {
        3
    } else if bytes.starts_with(b"\\") {
        1
    } else {
        0
    };

    while pos <= parent.len() {
        let next = parent[pos..]
            .find('\\')
            .map_or(parent.len(), |idx| pos + idx);
        let prefix = &parent[..next];
        if !prefix.is_empty() && !(prefix.len() == 2 && prefix.as_bytes()[1] == b':') {
            let wide = crate::strings::to_wide_z(prefix);
            if CreateDirectoryW(wide.as_ptr(), null_mut()) == FALSE {
                let err = last_error();
                if err == ERROR_ALREADY_EXISTS {
                    let attrs = GetFileAttributesW(wide.as_ptr());
                    if attrs == INVALID_FILE_ATTRIBUTES || attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
                        return ERROR_CANNOT_MAKE;
                    }
                } else {
                    return err;
                }
            }
        }
        if next == parent.len() {
            break;
        }
        pos = next + 1;
    }
    0
}

/// Insert or append a service `tag` into the guest registry value
/// `HKLM\SYSTEM\CurrentControlSet\Control\GroupOrderList\<group_name>`.
/// When `flags & SPSVCINST_TAGTOFRONT (1) != 0`, places `tag` first; otherwise
/// appends it if absent. Returns `ERROR_SUCCESS` (`0`) or a Win32 error code.
pub unsafe extern "win64" fn AddTagToGroupOrderListEntry(
    group_name: LPCWSTR,
    tag: u32,
    flags: u32,
) -> i32 {
    if group_name.is_null() || tag == 0 {
        return ERROR_INVALID_PARAMETER as i32;
    }
    let units = read_wide_units(group_name);
    if units.is_empty() {
        return ERROR_INVALID_PARAMETER as i32;
    }
    let mut name_z = units;
    name_z.push(0);

    let key_path = crate::strings::to_wide_z(r"SYSTEM\CurrentControlSet\Control\GroupOrderList");
    let mut key: HANDLE = null_mut();
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        key_path.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_QUERY_VALUE | KEY_SET_VALUE,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if rc != 0 {
        return rc as i32;
    }

    let mut ty = 0u32;
    let mut bytes_needed = 0u32;
    let qrc = RegQueryValueExW(
        key,
        name_z.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut bytes_needed,
    );
    let mut tags: Vec<u32> = Vec::new();
    if qrc == 0 {
        if ty != REG_BINARY || bytes_needed < 4 || bytes_needed % 4 != 0 || bytes_needed > 65536 {
            RegCloseKey(key);
            return ERROR_INVALID_DATA as i32;
        }
        let mut raw = vec![0u8; bytes_needed as usize];
        let mut read_len = bytes_needed;
        let qrc2 = RegQueryValueExW(
            key,
            name_z.as_ptr(),
            null_mut(),
            &mut ty,
            raw.as_mut_ptr(),
            &mut read_len,
        );
        if qrc2 != 0 {
            RegCloseKey(key);
            return qrc2 as i32;
        }
        let words: Vec<u32> = raw[..read_len as usize]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        if let Some((&count, rest)) = words.split_first() {
            tags.extend_from_slice(&rest[..rest.len().min(count as usize)]);
        }
    } else if qrc != err::ERROR_FILE_NOT_FOUND {
        RegCloseKey(key);
        return qrc as i32;
    }

    if flags & SPSVCINST_TAGTOFRONT != 0 {
        tags.retain(|&t| t != tag);
        tags.insert(0, tag);
    } else if !tags.contains(&tag) {
        tags.push(tag);
    }

    let mut out = Vec::with_capacity((tags.len() + 1) * 4);
    out.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for t in tags {
        out.extend_from_slice(&t.to_le_bytes());
    }
    let src = RegSetValueExW(
        key,
        name_z.as_ptr(),
        0,
        REG_BINARY,
        out.as_ptr(),
        out.len() as u32,
    );
    RegCloseKey(key);
    src as i32
}

pub use self::AddTagToGroupOrderListEntry as pSetupAddTagToGroupOrderListEntry;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW, WriteFile};
    use crate::strings::{from_wide, to_wide_z};
    use crate::teb::last_error;

    #[test]
    fn guid_helpers_round_trip_and_handle_unaligned_and_errors() {
        unsafe {
            let text = to_wide_z("{12345678-9ABC-DEF0-1122-334455667788}");
            let mut raw = [0u8; 20];
            let unaligned = raw.as_mut_ptr().add(1) as *mut GUID;
            assert_eq!(pSetupGuidFromString(text.as_ptr(), unaligned), 0);
            assert_eq!(pSetupIsGuidNull(unaligned), FALSE);

            let mut wide_raw = [0u8; 84];
            let wide_unaligned = wide_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(pSetupStringFromGuid(unaligned, wide_unaligned, 38), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(pSetupStringFromGuid(unaligned, wide_unaligned, 39), 0);
            let mut out_units = [0u16; 39];
            for (i, slot) in out_units.iter_mut().enumerate() {
                *slot = ptr::read_unaligned(wide_unaligned.add(i));
            }
            assert_eq!(from_wide(out_units.as_ptr()), "{12345678-9ABC-DEF0-1122-334455667788}");

            let zero = GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
            assert_eq!(pSetupIsGuidNull(&zero), TRUE);
            assert_eq!(pSetupIsGuidNull(null()), FALSE);

            let bad = to_wide_z("{not-a-guid}");
            assert_eq!(pSetupGuidFromString(bad.as_ptr(), unaligned), RPC_S_INVALID_STRING_UUID);
            assert_eq!(pSetupGuidFromString(null(), unaligned), ERROR_INVALID_PARAMETER);
            assert_eq!(pSetupStringFromGuid(null(), wide_unaligned, 39), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn concatenate_paths_and_file_title_handle_delimiters_and_sizing() {
        unsafe {
            let mut buf = [0u16; 64];
            let base = to_wide_z(r"C:\Dir\");
            buf[..base.len()].copy_from_slice(&base);
            let append = to_wide_z(r"\Sub\File.inf");
            let mut req = 0u32;
            assert_eq!(ConcatenatePaths(buf.as_mut_ptr(), append.as_ptr(), 8, &mut req), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(req, 20);
            assert_eq!(ConcatenatePaths(buf.as_mut_ptr(), append.as_ptr(), 64, &mut req), TRUE);
            assert_eq!(req, 20);
            assert_eq!(from_wide(buf.as_ptr()), r"C:\Dir\Sub\File.inf");

            let title = MyGetFileTitle(buf.as_ptr());
            assert_eq!(from_wide(title), "File.inf");
            let bare = to_wide_z("plain.txt");
            assert_eq!(MyGetFileTitle(bare.as_ptr()), bare.as_ptr());
            let drive = to_wide_z("D:item.bin");
            assert_eq!(from_wide(MyGetFileTitle(drive.as_ptr())), "item.bin");
            assert!(MyGetFileTitle(null()).is_null());
        }
    }

    #[test]
    fn file_timestamp_reads_and_updates_guest_vfs_file() {
        let _mount = crate::path::tests::temp_mount(r"C:\Temp");
        unsafe {
            let dir = to_wide_z(r"C:\Temp");
            let _ = crate::kernel32::file::CreateDirectoryW(dir.as_ptr(), null_mut());
            let path = to_wide_z(r"C:\Temp\setup_ts_test.txt");
            let h = CreateFileW(path.as_ptr(), 0x4000_0000, 7, null_mut(), 2, 0x80, null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            let data = b"ts";
            assert_eq!(WriteFile(h, data.as_ptr().cast(), 2, &mut written, null_mut()), TRUE);
            CloseHandle(h);

            let mut c = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut a = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut w = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            assert_eq!(GetSetFileTimestamp(path.as_ptr(), &mut c, &mut a, &mut w, 0), 0);
            assert!(w.to_u64() > 0);

            // Set a deterministic Windows FILETIME (2024-01-02T00:00:00Z = 133486272000000000).
            let target = FILETIME::from_u64(133_486_272_000_000_000);
            let mut set_a = target;
            let mut set_w = target;
            assert_eq!(
                GetSetFileTimestamp(path.as_ptr(), null_mut(), &mut set_a, &mut set_w, 1),
                0
            );
            let mut got_w = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            assert_eq!(
                GetSetFileTimestamp(path.as_ptr(), null_mut(), null_mut(), &mut got_w, 0),
                0
            );
            assert_eq!(got_w.to_u64() / 10_000_000, target.to_u64() / 10_000_000);

            DeleteFileW(path.as_ptr());
            let missing = to_wide_z(r"C:\Temp\setup_ts_missing_999.txt");
            assert_ne!(GetSetFileTimestamp(missing.as_ptr(), &mut c, &mut a, &mut w, 0), 0);
            assert_eq!(GetSetFileTimestamp(null(), &mut c, &mut a, &mut w, 0), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn center_window_relative_to_parent_centers_owned_popup() {
        use crate::user32::window::{CreateWindowExW, DestroyWindow};
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls = to_wide_z("STATIC");
            let owner = CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                0x8000_0000, // WS_POPUP
                100,
                200,
                400,
                300,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!owner.is_null());
            let popup = CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                0x8000_0000, // WS_POPUP with owner
                0,
                0,
                100,
                60,
                owner,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!popup.is_null());

            CenterWindowRelativeToParent(popup);
            let mut rc = RECT::default();
            assert_eq!(GetWindowRect(popup, &mut rc), TRUE);
            assert_eq!(rc.left, 250);
            assert_eq!(rc.top, 320);
            assert_eq!(rc.right - rc.left, 100);
            assert_eq!(rc.bottom - rc.top, 60);

            // Null / unowned windows are safely ignored without crashing.
            CenterWindowRelativeToParent(null_mut());
            CenterWindowRelativeToParent(owner);

            DestroyWindow(popup);
            DestroyWindow(owner);
        }
    }

    fn build_minimal_pe_with_version(ver_ms: u32, ver_ls: u32, lang_id: u16) -> Vec<u8> {
        fn push_node(out: &mut Vec<u8>, key: &str, value_len: u16, w_type: u16, val: &[u8], children: &[u8]) {
            let start = out.len();
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&value_len.to_le_bytes());
            out.extend_from_slice(&w_type.to_le_bytes());
            for ch in key.encode_utf16().chain(std::iter::once(0)) {
                out.extend_from_slice(&ch.to_le_bytes());
            }
            while out.len() % 4 != 0 {
                out.push(0);
            }
            out.extend_from_slice(val);
            while out.len() % 4 != 0 {
                out.push(0);
            }
            out.extend_from_slice(children);
            let total = (out.len() - start) as u16;
            out[start..start + 2].copy_from_slice(&total.to_le_bytes());
        }

        let mut fixed = vec![0u8; 52];
        fixed[0..4].copy_from_slice(&0xFEEF_04BDu32.to_le_bytes());
        fixed[8..12].copy_from_slice(&ver_ms.to_le_bytes());
        fixed[12..16].copy_from_slice(&ver_ls.to_le_bytes());

        let mut trans = Vec::new();
        let mut trans_val = [0u8; 4];
        trans_val[0..2].copy_from_slice(&lang_id.to_le_bytes());
        trans_val[2..4].copy_from_slice(&0x04B0u16.to_le_bytes());
        push_node(&mut trans, "Translation", 4, 0, &trans_val, &[]);

        let mut vfi = Vec::new();
        push_node(&mut vfi, "VarFileInfo", 0, 1, &[], &trans);

        let mut ver_blob = Vec::new();
        push_node(&mut ver_blob, "VS_VERSION_INFO", 52, 0, &fixed, &vfi);

        // Minimal PE32+ image: DOS(64) + PE(24) + Opt(240) + 1 Section(40) = 368 <= 512.
        // .rsrc starts at file offset 0x200, RVA 0x1000.
        let rsrc_rva: u32 = 0x1000;
        let rsrc_file_off: usize = 0x200;
        // 3 directory levels (each 16B header + 8B entry = 24B) + 16B data entry = 88B; data at +0x60.
        let data_rel: u32 = 0x60;
        let rsrc_size: u32 = data_rel + ver_blob.len() as u32;

        let mut img = vec![0u8; rsrc_file_off + rsrc_size as usize];
        img[0..2].copy_from_slice(b"MZ");
        img[60..64].copy_from_slice(&64u32.to_le_bytes());
        img[64..68].copy_from_slice(b"PE\0\0");
        img[70..72].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
        img[84..86].copy_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader = 240
        let opt = 88;
        img[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        // DataDirectory[2] = Resource table at opt + 112 + 16 = opt + 128
        img[opt + 128..opt + 132].copy_from_slice(&rsrc_rva.to_le_bytes());
        img[opt + 132..opt + 136].copy_from_slice(&rsrc_size.to_le_bytes());
        // Section header at opt + 240 = 328
        let sec = opt + 240;
        img[sec..sec + 5].copy_from_slice(b".rsrc");
        img[sec + 8..sec + 12].copy_from_slice(&rsrc_size.to_le_bytes());
        img[sec + 12..sec + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        img[sec + 16..sec + 20].copy_from_slice(&rsrc_size.to_le_bytes());
        img[sec + 20..sec + 24].copy_from_slice(&(rsrc_file_off as u32).to_le_bytes());

        // Level 0 (Type = 16 RT_VERSION -> subdir @ 24)
        let r = rsrc_file_off;
        img[r + 14..r + 16].copy_from_slice(&1u16.to_le_bytes());
        img[r + 16..r + 20].copy_from_slice(&16u32.to_le_bytes());
        img[r + 20..r + 24].copy_from_slice(&(0x8000_0000u32 | 24).to_le_bytes());
        // Level 1 (Name = 1 -> subdir @ 48)
        img[r + 24 + 14..r + 24 + 16].copy_from_slice(&1u16.to_le_bytes());
        img[r + 24 + 16..r + 24 + 20].copy_from_slice(&1u32.to_le_bytes());
        img[r + 24 + 20..r + 24 + 24].copy_from_slice(&(0x8000_0000u32 | 48).to_le_bytes());
        // Level 2 (Lang = lang_id -> data entry @ 72)
        img[r + 48 + 14..r + 48 + 16].copy_from_slice(&1u16.to_le_bytes());
        img[r + 48 + 16..r + 48 + 20].copy_from_slice(&u32::from(lang_id).to_le_bytes());
        img[r + 48 + 20..r + 48 + 24].copy_from_slice(&72u32.to_le_bytes());
        // Data entry at +72
        img[r + 72..r + 76].copy_from_slice(&(rsrc_rva + data_rel).to_le_bytes());
        img[r + 76..r + 80].copy_from_slice(&(ver_blob.len() as u32).to_le_bytes());
        img[r + data_rel as usize..r + data_rel as usize + ver_blob.len()]
            .copy_from_slice(&ver_blob);
        img
    }

    #[test]
    fn version_info_path_creation_and_group_order_list_work_with_unaligned_outputs() {
        let _mount = crate::path::tests::temp_mount(r"C:\SetupHelpersTest");
        unsafe {
            // 1. pSetupMakeSurePathExists creates intermediate directories for a filespec.
            let filespec = to_wide_z(r"C:\SetupHelpersTest\alpha\beta\gamma\sample.dll");
            assert_eq!(pSetupMakeSurePathExists(filespec.as_ptr()), 0);
            let dir_attrs = GetFileAttributesW(to_wide_z(r"C:\SetupHelpersTest\alpha\beta\gamma").as_ptr());
            assert_ne!(dir_attrs, INVALID_FILE_ATTRIBUTES);
            assert_ne!(dir_attrs & FILE_ATTRIBUTE_DIRECTORY, 0);
            // The trailing filename itself must NOT be created as a directory.
            assert_eq!(GetFileAttributesW(filespec.as_ptr()), INVALID_FILE_ATTRIBUTES);
            assert_eq!(pSetupMakeSurePathExists(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(pSetupMakeSurePathExists(to_wide_z("").as_ptr()), ERROR_INVALID_PARAMETER);

            // 2. GetVersionInfoFromImage reads PE32+ RT_VERSION into unaligned outputs.
            let pe = build_minimal_pe_with_version(0x0003_0007, 0x0001_002A, 0x0409);
            let hf = CreateFileW(filespec.as_ptr(), 0x4000_0000, 7, null_mut(), 2, 0x80, null_mut());
            assert_ne!(hf, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_eq!(
                WriteFile(hf, pe.as_ptr().cast(), pe.len() as u32, &mut written, null_mut()),
                TRUE
            );
            CloseHandle(hf);

            let mut vraw = [0xAAu8; 10];
            let mut lraw = [0xBBu8; 4];
            let vout = vraw.as_mut_ptr().add(1).cast::<u64>();
            let lout = lraw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetVersionInfoFromImage(filespec.as_ptr(), vout, lout), TRUE);
            assert_eq!(vout.read_unaligned(), 0x0003_0007_0001_002Au64);
            assert_eq!(lout.read_unaligned(), 0x0409u16);
            assert_eq!((vraw[0], vraw[9], lraw[0], lraw[3]), (0xAA, 0xAA, 0xBB, 0xBB));
            assert_eq!(GetVersionInfoFromImage(null(), vout, lout), FALSE);
            assert_eq!(
                GetVersionInfoFromImage(to_wide_z(r"C:\SetupHelpersTest\absent.dll").as_ptr(), vout, lout),
                FALSE
            );
            DeleteFileW(filespec.as_ptr());

            // 3. AddTagToGroupOrderListEntry & pSetupAddTagToGroupOrderListEntry
            let grp = to_wide_z("PortFactoryTestGroup");
            assert_eq!(AddTagToGroupOrderListEntry(grp.as_ptr(), 10, 0), 0);
            assert_eq!(pSetupAddTagToGroupOrderListEntry(grp.as_ptr(), 20, 0), 0);
            assert_eq!(AddTagToGroupOrderListEntry(grp.as_ptr(), 30, SPSVCINST_TAGTOFRONT), 0);
            assert_eq!(AddTagToGroupOrderListEntry(null(), 1, 0), ERROR_INVALID_PARAMETER as i32);
            assert_eq!(AddTagToGroupOrderListEntry(grp.as_ptr(), 0, 0), ERROR_INVALID_PARAMETER as i32);

            let mut key: HANDLE = null_mut();
            let kpath = to_wide_z(r"SYSTEM\CurrentControlSet\Control\GroupOrderList");
            assert_eq!(
                crate::advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, kpath.as_ptr(), 0, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut key),
                0
            );
            let mut ty = 0u32;
            let mut buf = [0u8; 32];
            let mut len = buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(key, grp.as_ptr(), null_mut(), &mut ty, buf.as_mut_ptr(), &mut len),
                0
            );
            assert_eq!(ty, REG_BINARY);
            assert_eq!(len, 16);
            let dwords: Vec<u32> = buf[..16]
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            assert_eq!(dwords, vec![3, 30, 10, 20]);
            crate::advapi32::RegDeleteValueW(key, grp.as_ptr());
            RegCloseKey(key);
        }
    }
}
