//! version.dll: PE `RT_VERSION` (`VS_VERSIONINFO`) file version resource queries.
//!
//! Extracts the raw `RT_VERSION` (type 16) resource from PE32 / PE32+ files on disk
//! (via `crate::path::to_host`) and implements `GetFileVersionInfoSize{A,W,ExA,ExW}`,
//! `GetFileVersionInfo{A,W,ExA,ExW}`, and `VerQueryValue{A,W}` for `\`,
//! `\VarFileInfo\Translation`, and `\StringFileInfo\<langcp>\<key>`.
//!
//! Resource language order and query semantics adapted from Wine 12.0-rc2
//! dlls/kernelbase/version.c and dlls/version/tests/info.c. Copyright
//! 1996,1997 Marcus Meissner, 1997 David Cuthbert, 1999 Ulrich Weigand,
//! 2005 Paul Vriens, 2004 Stefan Leichter, 2017 Akihiro Sagawa.
//! Adapted portions LGPL-2.1-or-later.

use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
mod install;
// @exports VerInstallFileA VerInstallFileW
pub use install::{
    VerInstallFileA, VerInstallFileW,
};

mod info;
mod pe;
pub(crate) use pe::version_resource;

#[inline]
fn align4(v: usize) -> usize {
    (v + 3) & !3
}

#[inline]
fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

const LOCALIZED: u32 = 1;

pub(crate) fn load_version_blob(win_file: &str) -> Option<Vec<u8>> {
    load_version(win_file, LOCALIZED).ok()
}

fn open_version_file(win_file: &str) -> Result<std::fs::File, u32> {
    use std::os::unix::fs::OpenOptionsExt;
    const ERROR_BAD_PATHNAME: u32 = 161;

    if win_file.is_empty() {
        return Err(ERROR_BAD_PATHNAME);
    }
    let host = crate::path::to_host(win_file).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    if crate::path::device_name(win_file).is_some()
        || crate::path::is_host_private_keystore_path(&host)
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let io_error = |e: std::io::Error| errno_to_win32(e.raw_os_error().unwrap_or(libc::EIO));
    if !host.metadata().map_err(io_error)?.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(host)
        .map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(file)
}

fn load_version(win_file: &str, flags: u32) -> Result<Vec<u8>, u32> {
    use std::os::fd::AsFd;
    const GENERIC_READ: u32 = 0x8000_0000;
    const SHARE_READ_WRITE: u32 = 3;

    let file = open_version_file(win_file)?;
    let _lease = crate::kernel32::file::reserve_file_share(
        file.as_fd(), GENERIC_READ, SHARE_READ_WRITE,
    )?;
    let preferred = if flags & LOCALIZED != 0 {
        crate::ntdll::resource_language_order(0).into_iter().map(u32::from).collect::<Vec<_>>()
    } else {
        vec![0x409, 0]
    };
    version_resource(&file, &preferred).map_err(|e| {
        if e == pe::ERROR_FILE_INVALID { ERROR_RESOURCE_DATA_NOT_FOUND } else { e }
    })
}

/// Parsed node inside a UTF-16 `VS_VERSIONINFO` tree.
struct VerNode {
    key: String,
    value_off: usize,
    value_len_raw: usize, // words for string (wType==1), bytes for binary (wType==0)
    is_string: bool,
    children_off: usize,
    end_off: usize,
}

fn parse_node(block: &[u8], off: usize, limit: usize) -> Option<VerNode> {
    if off + 6 > limit || off + 6 > block.len() {
        return None;
    }
    let w_length = rd_u16(block, off)? as usize;
    if w_length < 6 {
        return None;
    }
    let w_value_len = rd_u16(block, off + 2)? as usize;
    let w_type = rd_u16(block, off + 4)?;
    let end_off = off.checked_add(w_length)?;
    if end_off > limit || end_off > block.len() || w_type > 1 {
        return None;
    }
    let mut pos = off + 6;
    let mut key_u16 = Vec::new();
    loop {
        if pos + 2 > end_off {
            return None;
        }
        let ch = rd_u16(block, pos)?;
        pos += 2;
        if ch == 0 {
            break;
        }
        key_u16.push(ch);
    }
    let key = String::from_utf16_lossy(&key_u16);
    let mut value_off = align4(pos);
    let is_string = w_type == 1;
    let value_bytes = if is_string { w_value_len * 2 } else { w_value_len };
    if value_off.checked_add(value_bytes)? > end_off && value_bytes != 0 {
        return None;
    }
    let children_off = align4(value_off + value_bytes).min(end_off);
    if value_off >= end_off {
        // Empty leaf values point to their own key terminator.
        value_off = pos - 2;
    }
    Some(VerNode {
        key,
        value_off,
        value_len_raw: w_value_len,
        is_string,
        children_off,
        end_off,
    })
}

/// Find a value in a UTF-16 `VS_VERSIONINFO` block for a sub-block path like
/// `"\\"`, `"\\VarFileInfo\\Translation"`, or `"\\StringFileInfo\\040904b0\\FileVersion"`.
/// Returns `(byte_offset, raw_len, is_string)`.
pub(crate) fn query_ver_node(block: &[u8], sub: &str) -> Option<(usize, usize, bool)> {
    let root = parse_node(block, 0, block.len())?;
    let trimmed = sub.trim_start_matches('\\');
    if trimmed.is_empty() {
        // "\" -> VS_FIXEDFILEINFO
        if root.value_len_raw == 0 || root.value_off + root.value_len_raw > root.end_off {
            return None;
        }
        return Some((root.value_off, root.value_len_raw, false));
    }
    let parts: Vec<&str> = trimmed.split('\\').filter(|s| !s.is_empty()).collect();
    let mut cur_start = root.children_off;
    let mut cur_end = root.end_off;
    for (depth, want) in parts.iter().enumerate() {
        let mut p = align4(cur_start);
        let mut found = None;
        while p + 6 <= cur_end {
            let Some(node) = parse_node(block, p, cur_end) else { break };
            if node.key.eq_ignore_ascii_case(want) {
                found = Some(node);
                break;
            }
            let next = align4(node.end_off);
            if next <= p {
                break;
            }
            p = next;
        }
        let node = found?;
        if depth + 1 == parts.len() {
            return Some((node.value_off, node.value_len_raw, node.is_string));
        }
        cur_start = node.children_off;
        cur_end = node.end_off;
    }
    None
}

pub unsafe extern "win64" fn GetFileVersionInfoSizeW(file: LPCWSTR, handle: *mut u32) -> u32 {
    info::size(file as usize, true, LOCALIZED, handle)
}

pub unsafe extern "win64" fn GetFileVersionInfoSizeA(file: LPCSTR, handle: *mut u32) -> u32 {
    info::size(file as usize, false, LOCALIZED, handle)
}

pub unsafe extern "win64" fn GetFileVersionInfoSizeExW(flags: u32, file: LPCWSTR, handle: *mut u32) -> u32 {
    info::size(file as usize, true, flags, handle)
}

pub unsafe extern "win64" fn GetFileVersionInfoSizeExA(flags: u32, file: LPCSTR, handle: *mut u32) -> u32 {
    info::size(file as usize, false, flags, handle)
}

pub unsafe extern "win64" fn GetFileVersionInfoW(file: LPCWSTR, _handle: u32, len: u32, data: *mut u8) -> BOOL {
    info::fill(file as usize, true, LOCALIZED, len, data)
}

pub unsafe extern "win64" fn GetFileVersionInfoA(file: LPCSTR, _handle: u32, len: u32, data: *mut u8) -> BOOL {
    info::fill(file as usize, false, LOCALIZED, len, data)
}

pub unsafe extern "win64" fn GetFileVersionInfoExW(flags: u32, file: LPCWSTR, _handle: u32, len: u32, data: *mut u8) -> BOOL {
    info::fill(file as usize, true, flags, len, data)
}

pub unsafe extern "win64" fn GetFileVersionInfoExA(flags: u32, file: LPCSTR, _handle: u32, len: u32, data: *mut u8) -> BOOL {
    info::fill(file as usize, false, flags, len, data)
}

pub unsafe extern "win64" fn VerQueryValueW(block: *const u8, sub: LPCWSTR, out: *mut *mut u8, len: *mut u32) -> BOOL {
    info::query(block, sub as usize, true, out, len)
}

pub unsafe extern "win64" fn VerQueryValueA(block: *const u8, sub: LPCSTR, out: *mut *mut u8, len: *mut u32) -> BOOL {
    info::query(block, sub as usize, false, out, len)
}

// Wine 12.0-rc2 dlls/kernelbase/locale.c, VerLanguageNameA/W.
// Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio César
// Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2002, 2019 Alexandre
// Julliard. LGPL-2.1-or-later.
const LOCALE_SENGLANGUAGE: u32 = 0x1001;

pub unsafe extern "win64" fn VerLanguageNameA(lang: u32, dst: LPSTR, cap: u32) -> u32 {
    info::language(lang, dst, false, cap)
}

pub unsafe extern "win64" fn VerLanguageNameW(lang: u32, dst: LPWSTR, cap: u32) -> u32 {
    info::language(lang, dst.cast(), true, cap)
}

// VerFindFile adapted from Wine 12.0-rc2 dlls/kernelbase/version.c.
// Copyright 1996,1997 Marcus Meissner, 1997 David Cuthbert,
// 1999 Ulrich Weigand, 2005 Paul Vriens. LGPL-2.1-or-later.
const VFFF_ISSHAREDFILE: u32 = 1;
const VFF_CURNEDEST: u32 = 1;
const VFF_FILEINUSE: u32 = 2;
const VFF_BUFFTOOSMALL: u32 = 4;

unsafe fn version_file_exists(directory: Option<&str>, filename: &str, exclusive: bool) -> bool {
    use crate::kernel32::file::{is_file_in_use, SearchPathW};
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    let path = if let Some(dir) = directory {
        let separator = if dir.is_empty() || dir.ends_with('\\') {
            ""
        } else {
            "\\"
        };
        format!("{dir}{separator}{filename}")
    } else {
        let name = to_wide_z(filename);
        let mut buf = vec![0u16; 260];
        let n = SearchPathW(
            null(),
            name.as_ptr(),
            null(),
            260,
            buf.as_mut_ptr(),
            null_mut(),
        );
        if n == 0 || n >= 260 {
            return false;
        }
        String::from_utf16_lossy(&buf[..n as usize])
    };
    // A zero-access metadata handle does not participate in share denial.
    // Probe the already-opened inode for conflicting data leases explicitly.
    let Ok(file) = open_version_file(&path) else {
        return false;
    };
    !exclusive || matches!(is_file_in_use(&file), Ok(false))
}

unsafe fn version_directories(
    flags: u32,
    file: Option<&str>,
    app_dir: Option<&str>,
    ansi: bool,
) -> (String, String, u32) {
    use crate::kernel32::sysinfo::{GetSystemDirectoryW, GetWindowsDirectoryW};
    let mut sys = [0u16; 260];
    let mut win = [0u16; 260];
    GetSystemDirectoryW(sys.as_mut_ptr(), 260);
    GetWindowsDirectoryW(win.as_mut_ptr(), 260);
    let system = crate::strings::from_wide(sys.as_ptr());
    let windows = crate::strings::from_wide(win.as_ptr());
    let shared = flags & VFFF_ISSHAREDFILE != 0;
    let dest = if shared {
        system.as_str()
    } else {
        app_dir.unwrap_or_default()
    };
    let mut current = "";
    let mut status = 0;
    if let Some(file) = file {
        let exists = |dir: &str| version_file_exists(Some(dir), file, false);
        let in_dest = exists(dest);
        if in_dest {
            current = dest;
        } else if shared {
            if let Some(dir) = app_dir.filter(|dir| exists(dir)) {
                current = dir;
                status |= VFF_CURNEDEST;
            }
        } else if let Some(dir) = [windows.as_str(), system.as_str()]
            .into_iter()
            .find(|dir| exists(dir))
        {
            current = dir;
            status |= VFF_CURNEDEST;
        }
        // Wine's ANSI entry point tests an absent destination even if no
        // other copy exists. Its Unicode entry point always tries exclusivity.
        if ansi {
            let different = if shared || !dest.is_empty() {
                !in_dest
            } else {
                version_file_exists(None, file, false)
            };
            status = if different { VFF_CURNEDEST } else { 0 };
        }
        if (!ansi || exists(current)) && !version_file_exists(Some(current), file, true) {
            status |= VFF_FILEINUSE;
        }
    }
    (current.to_owned(), dest.to_owned(), status)
}

pub unsafe extern "win64" fn VerFindFileA(
    flags: u32,
    filename: LPCSTR,
    _win_dir: LPCSTR,
    app_dir: LPCSTR,
    current: LPSTR,
    current_len: *mut u32,
    dest: LPSTR,
    dest_len: *mut u32,
) -> u32 {
    info::find_file(
        flags, false, filename as usize, app_dir as usize,
        (current, current_len), (dest, dest_len),
    )
}

pub unsafe extern "win64" fn VerFindFileW(
    flags: u32,
    filename: LPCWSTR,
    _win_dir: LPCWSTR,
    app_dir: LPCWSTR,
    current: LPWSTR,
    current_len: *mut u32,
    dest: LPWSTR,
    dest_len: *mut u32,
) -> u32 {
    info::find_file(
        flags, true, filename as usize, app_dir as usize,
        (current.cast(), current_len), (dest.cast(), dest_len),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::info::populate_ansi_pool;
    mod inputs;

    #[test]
    fn language_names_use_locale_info_and_accept_packed_buffers() {
        unsafe {
            let n = VerLanguageNameW(0x0409, std::ptr::null_mut(), 0);
            assert_eq!(n, 8);
            let mut packed = [0xcc_u8; 18];
            let dst = packed.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(VerLanguageNameW(0x0409, dst, n - 1), 0);
            assert_eq!(VerLanguageNameW(0x1000409, dst, n), n);
            assert_eq!(crate::strings::from_wide(dst), "English");
            assert_eq!((packed[0], packed[17]), (0xcc, 0xcc));
            let mut buf = [0xccu8; 9];
            assert_eq!(VerLanguageNameA(0x0409, buf.as_mut_ptr(), n), n);
            assert_eq!(&buf[..8], b"English\0");
            assert_eq!(buf[8], 0xcc);
        }
    }

    #[test]
    fn find_file_sizes_count_nul_and_truncate_without_overwriting_guards() {
        use std::ptr::{null, null_mut};
        unsafe {
            let app = crate::strings::to_wide_z(r"C:\files");
            let mut cur_len = 1;
            let mut cur = [0xccu16; 2];
            let mut data = [0xccu8; 16];
            let out = data.as_mut_ptr().add(1).cast::<u16>();
            let size = data.as_mut_ptr().add(11).cast::<u32>();
            size.write_unaligned(4);
            assert_eq!(VerFindFileW(0, null(), null(), app.as_ptr(), cur.as_mut_ptr(), &mut cur_len, out, size), VFF_BUFFTOOSMALL);
            assert_eq!(size.read_unaligned() as usize, app.len());
            assert_eq!(cur_len, 1);
            assert_eq!(cur, [0, 0xcc]);
            assert_eq!(crate::strings::from_wide(out), "C:\\");
            assert_eq!((data[0], data[9], data[15]), (0xcc, 0xcc, 0xcc));

            let mut len = 64;
            let mut buf = [0xccu8; 64];
            assert_eq!(VerFindFileA(VFFF_ISSHAREDFILE, null(), null(), null(), null_mut(), null_mut(), buf.as_mut_ptr(), &mut len), 0);
            let sys = crate::strings::from_ansi(buf.as_ptr());
            assert!(sys.to_ascii_lowercase().ends_with(r"\system32"));
            assert_eq!(sys.len() + 1, len as usize);
            let mut untouched = 7;
            assert_eq!(VerFindFileA(0, null(), null(), null(), null_mut(), &mut untouched, null_mut(), null_mut()), 0);
            assert_eq!(untouched, 7);
        }
    }

    #[test]
    fn find_file_reports_ansi_and_unicode_missing_file_flags() {
        use std::ptr::{null, null_mut};
        unsafe {
            let missing = b"version-test-absent-23b92a5e.dll\0";
            let dir = b"C:\\version-test-absent-23b92a5e\0";
            assert_eq!(VerFindFileA(0, missing.as_ptr(), null(), dir.as_ptr(), null_mut(), null_mut(), null_mut(), null_mut()), VFF_CURNEDEST);
            let name = crate::strings::to_wide_z("version-test-absent-23b92a5e.dll");
            let dir = crate::strings::to_wide_z(r"C:\version-test-absent-23b92a5e");
            assert_eq!(VerFindFileW(0, name.as_ptr(), null(), dir.as_ptr(), null_mut(), null_mut(), null_mut(), null_mut()), VFF_FILEINUSE);
        }
    }

    fn push_node(out: &mut Vec<u8>, key: &str, value_len_field: u16, w_type: u16, value: &[u8], children: &[u8]) {
        let start = out.len();
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&value_len_field.to_le_bytes());
        out.extend_from_slice(&w_type.to_le_bytes());
        for ch in key.encode_utf16().chain(std::iter::once(0)) {
            out.extend_from_slice(&ch.to_le_bytes());
        }
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(value);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(children);
        let total = (out.len() - start) as u16;
        out[start..start + 2].copy_from_slice(&total.to_le_bytes());
    }

    fn build_sample_vs_versioninfo() -> Vec<u8> {
        // VS_FIXEDFILEINFO (52 bytes)
        let mut fixed = vec![0u8; 52];
        fixed[0..4].copy_from_slice(&0xFEEF_04BDu32.to_le_bytes());
        fixed[8..12].copy_from_slice(&0x0002_000Fu32.to_le_bytes()); // FileVersionMS = 2.15
        fixed[12..16].copy_from_slice(&0x0001_0064u32.to_le_bytes()); // FileVersionLS = 1.100

        let mut str_entry = Vec::new();
        let fv: Vec<u8> = "2.15.1.100\0".encode_utf16().flat_map(|w| w.to_le_bytes()).collect();
        push_node(&mut str_entry, "FileVersion", 11, 1, &fv, &[]);

        let mut str_table = Vec::new();
        push_node(&mut str_table, "040904b0", 0, 1, &[], &str_entry);

        let mut sfi = Vec::new();
        push_node(&mut sfi, "StringFileInfo", 0, 1, &[], &str_table);

        let mut trans = Vec::new();
        push_node(&mut trans, "Translation", 4, 0, &[0x09, 0x04, 0xB0, 0x04], &[]);
        let mut vfi = Vec::new();
        push_node(&mut vfi, "VarFileInfo", 0, 1, &[], &trans);

        let mut children = Vec::new();
        children.extend_from_slice(&sfi);
        while children.len() % 4 != 0 {
            children.push(0);
        }
        children.extend_from_slice(&vfi);

        let mut root = Vec::new();
        push_node(&mut root, "VS_VERSION_INFO", 52, 0, &fixed, &children);
        root
    }

    #[test]
    fn ver_query_value_a_and_w_roundtrip() {
        let raw = build_sample_vs_versioninfo();
        let total = align4(raw.len()) + 8 + align4((raw.len() + 1) / 2);
        let mut buf = vec![0u8; total];
        buf[..raw.len()].copy_from_slice(&raw);
        populate_ansi_pool(&mut buf, raw.len());

        unsafe {
            // Query "\" -> VS_FIXEDFILEINFO
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            assert_eq!(VerQueryValueA(buf.as_ptr(), b"\\\0".as_ptr(), &mut ptr, &mut len), TRUE);
            assert_eq!(len, 52);
            assert_eq!(std::ptr::read_unaligned(ptr as *const u32), 0xFEEF_04BD);

            // Query "\VarFileInfo\Translation"
            assert_eq!(
                VerQueryValueA(buf.as_ptr(), b"\\VarFileInfo\\Translation\0".as_ptr(), &mut ptr, &mut len),
                TRUE
            );
            assert_eq!(len, 4);
            assert_eq!(std::ptr::read_unaligned(ptr as *const u16), 0x0409);
            assert_eq!(std::ptr::read_unaligned(ptr.add(2) as *const u16), 0x04B0);

            // Query "\StringFileInfo\040904b0\FileVersion" (ANSI)
            assert_eq!(
                VerQueryValueA(buf.as_ptr(), b"\\StringFileInfo\\040904b0\\FileVersion\0".as_ptr(), &mut ptr, &mut len),
                TRUE
            );
            assert_eq!(crate::strings::from_ansi(ptr), "2.15.1.100");
            assert_eq!(len, 11);

            // Query same key via VerQueryValueW
            let wsub: Vec<u16> = "\\StringFileInfo\\040904b0\\FileVersion\0".encode_utf16().collect();
            assert_eq!(VerQueryValueW(buf.as_ptr(), wsub.as_ptr(), &mut ptr, &mut len), TRUE);
            assert_eq!(crate::strings::from_wide(ptr as *const u16), "2.15.1.100");
            assert_eq!(len, 11);

            // Empty string / NULL (A) returns VS_FIXEDFILEINFO.
            ptr = std::ptr::null_mut();
            len = 0;
            assert_eq!(VerQueryValueA(buf.as_ptr(), std::ptr::null(), &mut ptr, &mut len), TRUE);
            assert_eq!(len, 52);
            assert_eq!(std::ptr::read_unaligned(ptr as *const u32), 0xFEEF_04BD);

            ptr = std::ptr::null_mut();
            len = 0;
            assert_eq!(VerQueryValueA(buf.as_ptr(), b"\0".as_ptr(), &mut ptr, &mut len), TRUE);
            assert_eq!(len, 52);

            let empty_w = [0u16];
            ptr = std::ptr::null_mut();
            len = 0;
            assert_eq!(VerQueryValueW(buf.as_ptr(), empty_w.as_ptr(), &mut ptr, &mut len), TRUE);
            assert_eq!(len, 52);

            // Intermediate container node (wValueLength == 0) returns TRUE with len == 0.
            let sentinel = 0x1234_5678usize as *mut u8;
            ptr = sentinel;
            len = 99;
            assert_eq!(VerQueryValueA(buf.as_ptr(), b"StringFileInfo\0".as_ptr(), &mut ptr, &mut len), TRUE);
            assert_eq!(len, 0);
            assert_ne!(ptr, sentinel);

            // Missing key leaves caller's output pointer untouched, sets len == 0, and ERROR_RESOURCE_TYPE_NOT_FOUND.
            ptr = sentinel;
            len = 99;
            crate::teb::set_last_error(0);
            assert_eq!(VerQueryValueA(buf.as_ptr(), b"MissingKey\0".as_ptr(), &mut ptr, &mut len), FALSE);
            assert_eq!(ptr, sentinel);
            assert_eq!(len, 0);
            assert_eq!(crate::teb::last_error(), ERROR_RESOURCE_TYPE_NOT_FOUND);

            let miss_w: Vec<u16> = "MissingKey\0".encode_utf16().collect();
            ptr = sentinel;
            len = 99;
            crate::teb::set_last_error(0);
            assert_eq!(VerQueryValueW(buf.as_ptr(), miss_w.as_ptr(), &mut ptr, &mut len), FALSE);
            assert_eq!(ptr, sentinel);
            assert_eq!(len, 0);
            assert_eq!(crate::teb::last_error(), ERROR_RESOURCE_TYPE_NOT_FOUND);
        }
    }
}
