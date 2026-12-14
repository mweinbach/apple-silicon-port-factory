//! SetupAPI GUID, path, and guest-file timestamp utilities.
//! Contracts adapted from ReactOS `dll/win32/setupapi/misc.c` (LGPL-2.1-or-later)
//! and Windows SetupAPI wide-string utility conventions.

use super::*;
use crate::kernel32::file::{CreateFileW, GetFileTime, SetFileTime};
use crate::kernel32::threads::CloseHandle;
use crate::teb::last_error;
use std::ptr::{self, null, null_mut};

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const RPC_S_INVALID_STRING_UUID: u32 = 1705;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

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
}
