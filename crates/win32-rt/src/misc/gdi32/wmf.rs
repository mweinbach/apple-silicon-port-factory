//! Standard Win16 WMF data behind Win64 GDI HMETAFILE objects. Adapted
//! from Wine 12.0-rc2 dlls/gdi32/metafile.c, Copyright 1994 David W.
//! Metcalfe, 1996 Niels de Carpentier, Albrecht Kleine and Huw Davies.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A raw WMF is an 18-byte METAHEADER and WORD-sized records, distinct
//! from Aldus placeable headers and enhanced metafiles. Immutable bytes
//! can be retained throughout a callback, even if it deletes the HMETAFILE.

use super::{objs, Obj, NEXT};
use crate::kernel32::{
    file::{CreateFileW, ReadFile, WriteFile},
    threads::CloseHandle,
};
use crate::types::{err, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCSTR, LPCWSTR, TRUE};
use crate::user32::guest;
use std::ptr::null_mut;
use std::sync::{atomic::Ordering, Arc};

mod play;
pub(super) use play::{playback, valid_callback};
pub use play::{
    EnumMetaFile, GdiIsMetaFileDC, GdiIsPlayMetafileDC, PlayMetaFile, PlayMetaFileRecord,
};

const HEADER: usize = 18;
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn fail(code: u32) -> usize {
    crate::teb::set_last_error(code);
    0
}

fn declared_size(header: &[u8]) -> Option<usize> {
    if !header.starts_with(&[1, 0, 9, 0, 0, 3]) {
        return None;
    }
    let words = u32::from_le_bytes(header.get(6..10)?.try_into().ok()?);
    let len = (words as usize).checked_mul(2)?;
    (HEADER + 6..=MAX_BYTES).contains(&len).then_some(len)
}

fn create(bits: Arc<[u8]>) -> usize {
    let handle = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(handle, Obj::MetaFile(bits));
    handle
}

/// Snapshot handle ownership without keeping the GDI object lock while
/// parsing, invoking callbacks or transferring file data.
pub(crate) fn metafile_bits(hmf: usize) -> Option<Arc<[u8]>> {
    match objs().lock().unwrap().get(&hmf) {
        Some(Obj::MetaFile(bits)) => Some(bits.clone()),
        _ => {
            fail(err::ERROR_INVALID_HANDLE);
            None
        }
    }
}

pub(super) fn create_validated(mut bytes: Vec<u8>) -> usize {
    let Some(len) = declared_size(&bytes) else {
        return fail(err::ERROR_INVALID_DATA);
    };
    // Share the pure record iterator with the image decoder. This checks
    // record extents, advertised maximum record size and the final META_EOF.
    if crate::misc::gdiplus::validated_wmf_len(&bytes) != Some(len) {
        return fail(err::ERROR_INVALID_DATA);
    }
    bytes.truncate(len);
    create(bytes.into())
}

pub unsafe extern "win64" fn SetMetaFileBitsEx(bytes: u32, src: *const u8) -> usize {
    let len = bytes as usize;
    if len % 2 != 0 || !(HEADER + 6..=MAX_BYTES).contains(&len) {
        return fail(err::ERROR_INVALID_DATA);
    }
    if !guest::valid(src as usize, len, false) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut owned = Vec::new();
    if owned.try_reserve_exact(len).is_err() {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    owned.extend_from_slice(std::slice::from_raw_parts(src, len));
    create_validated(owned)
}

pub unsafe extern "win64" fn GetMetaFileBitsEx(hmf: usize, bytes: u32, dst: *mut u8) -> u32 {
    let Some(bits) = metafile_bits(hmf) else {
        return 0;
    };
    if dst.is_null() {
        return bits.len() as u32;
    }
    let copy = (bytes as usize).min(bits.len());
    if copy == 0 {
        return 0;
    }
    if !guest::valid(dst as usize, copy, true) {
        return fail(err::ERROR_NOACCESS) as u32;
    }
    std::ptr::copy(bits.as_ptr(), dst, copy);
    copy as u32
}

pub unsafe extern "win64" fn DeleteMetaFile(hmf: usize) -> BOOL {
    let mut objects = objs().lock().unwrap();
    if !matches!(objects.get(&hmf), Some(Obj::MetaFile(_))) {
        return fail(err::ERROR_INVALID_HANDLE) as BOOL;
    }
    let old = objects.remove(&hmf);
    drop(objects);
    drop(old);
    TRUE
}

/// Decode one (filename) or two (EMF description) NUL-terminated strings.
/// The terminating NULs are part of the saved sequence.
pub(super) unsafe fn terminated_wide(
    name: *const u8,
    ansi: bool,
    mut strings: usize,
) -> Option<Vec<u16>> {
    let width = if ansi { 1 } else { 2 };
    let limit = crate::heap::size(name.cast_mut().cast())
        .unwrap_or(usize::MAX)
        .min(32768 * width);
    let mut checked = 0;
    let mut out = Vec::new();
    for offset in (0..limit).step_by(width) {
        let address = (name as usize).checked_add(offset)?;
        if offset + width > limit {
            return None;
        }
        if offset + width > checked {
            let size = (4096 - (address & 4095)).max(width).min(limit - offset);
            if !guest::valid(address, size, false) {
                return None;
            }
            checked = offset + size;
        }
        let unit = if ansi {
            *name.add(offset) as u16
        } else {
            name.add(offset).cast::<u16>().read_unaligned()
        };
        out.push(unit);
        if unit == 0 {
            strings -= 1;
            if strings == 0 {
                if !ansi {
                    return Some(out);
                }
                let bytes = out.into_iter().map(|c| c as u8).collect::<Vec<_>>();
                use crate::kernel32::string::{decode_cp_to_utf16, resolve_cp};
                return decode_cp_to_utf16(resolve_cp(0), &bytes).ok();
            }
        }
    }
    None
}

#[derive(Debug)]
pub(super) struct File(usize);
impl Drop for File {
    fn drop(&mut self) {
        let error = crate::teb::last_error();
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
        crate::teb::set_last_error(error);
    }
}

impl File {
    pub(super) unsafe fn open(name: *const u8, ansi: bool, write: bool) -> Option<Self> {
        let Some(path) = terminated_wide(name, ansi, 1).filter(|v| v.len() > 1) else {
            fail(err::ERROR_INVALID_PARAMETER);
            return None;
        };
        let (access, share, creation) = if write {
            (0x4000_0000, 0, 2) // GENERIC_WRITE, CREATE_ALWAYS
        } else {
            (0x8000_0000, 1, 3) // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING
        };
        let h = CreateFileW(
            path.as_ptr(),
            access,
            share,
            null_mut(),
            creation,
            0,
            null_mut(),
        );
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then(|| Self(h as usize))
    }

    pub(super) unsafe fn write(&self, bytes: &[u8]) -> bool {
        let mut n = 0;
        if WriteFile(
            self.0 as HANDLE,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut n,
            null_mut(),
        ) == FALSE
        {
            return false;
        }
        if n as usize != bytes.len() {
            fail(29); // ERROR_WRITE_FAULT
            return false;
        }
        true
    }

    pub(super) unsafe fn read(&self, out: &mut [u8]) -> bool {
        let mut got = 0;
        if ReadFile(
            self.0 as HANDLE,
            out.as_mut_ptr().cast(),
            out.len() as u32,
            &mut got,
            null_mut(),
        ) == FALSE
        {
            return false;
        }
        if got as usize != out.len() {
            fail(err::ERROR_INVALID_DATA);
            return false;
        }
        true
    }
}

unsafe fn load(name: *const u8, ansi: bool) -> usize {
    let Some(file) = File::open(name, ansi, false) else {
        return 0;
    };
    let mut bytes = vec![0u8; HEADER];
    if !file.read(&mut bytes) {
        return 0;
    }
    let Some(len) = declared_size(&bytes) else {
        return fail(err::ERROR_INVALID_DATA);
    };
    if bytes.try_reserve_exact(len - HEADER).is_err() {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    bytes.resize(len, 0);
    if !file.read(&mut bytes[HEADER..]) {
        return 0;
    }
    create_validated(bytes)
}

unsafe fn copy(hmf: usize, name: *const u8, ansi: bool) -> usize {
    let Some(bits) = metafile_bits(hmf) else {
        return 0;
    };
    if !name.is_null() {
        let Some(file) = File::open(name, ansi, true) else {
            return 0;
        };
        if !file.write(&bits) {
            return 0;
        }
    }
    create(bits)
}

pub unsafe extern "win64" fn GetMetaFileA(name: LPCSTR) -> usize {
    load(name.cast(), true)
}

pub unsafe extern "win64" fn GetMetaFileW(name: LPCWSTR) -> usize {
    load(name.cast(), false)
}

pub unsafe extern "win64" fn CopyMetaFileA(hmf: usize, name: LPCSTR) -> usize {
    copy(hmf, name.cast(), true)
}

pub unsafe extern "win64" fn CopyMetaFileW(hmf: usize, name: LPCWSTR) -> usize {
    copy(hmf, name.cast(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{CreateCompatibleDC, DeleteDC, DeleteObject, GetObjectType};
    use std::ptr::null;

    const EMPTY: [u8; 24] = [
        1, 0, 9, 0, 0, 3, 12, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn classic_metafile_signatures_copy_lengths_and_lifetime() {
        unsafe {
            let _: unsafe extern "win64" fn(u32, *const u8) -> usize = SetMetaFileBitsEx;
            let _: unsafe extern "win64" fn(usize, u32, *mut u8) -> u32 = GetMetaFileBitsEx;
            let _: unsafe extern "win64" fn(usize, LPCWSTR) -> usize = CopyMetaFileW;
            for (name, ptr) in [
                ("GetMetaFileA", GetMetaFileA as *const ()),
                ("GetMetaFileW", GetMetaFileW as *const ()),
                ("CopyMetaFileA", CopyMetaFileA as *const ()),
                ("CopyMetaFileW", CopyMetaFileW as *const ()),
                ("SetMetaFileBitsEx", SetMetaFileBitsEx as *const ()),
                ("GetMetaFileBitsEx", GetMetaFileBitsEx as *const ()),
                ("DeleteMetaFile", DeleteMetaFile as *const ()),
            ] {
                assert_eq!(crate::lookup("gdi32.dll", name), Some(ptr), "{name}");
            }

            let mut unaligned = [0x5eu8; 26];
            unaligned[1..25].copy_from_slice(&EMPTY);
            let h = SetMetaFileBitsEx(24, unaligned.as_ptr().add(1));
            assert_ne!(h, 0);
            assert_eq!(GetObjectType(h), 9);
            assert_eq!(DeleteObject(h), FALSE);
            assert_eq!(GetMetaFileBitsEx(h, 3, null_mut()), 24);
            unaligned.fill(0x5e);
            assert_eq!(GetMetaFileBitsEx(h, 19, unaligned.as_mut_ptr().add(1)), 19);
            assert_eq!(&unaligned[1..20], &EMPTY[..19]);
            assert_eq!((unaligned[0], unaligned[20]), (0x5e, 0x5e));
            let copy = CopyMetaFileW(h, null());
            assert_ne!(copy, h);
            let bytes = metafile_bits(h).unwrap();
            assert_eq!(DeleteMetaFile(h), TRUE);
            assert_eq!(GetMetaFileBitsEx(h, 0, null_mut()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DeleteMetaFile(h), FALSE);
            assert_eq!(metafile_bits(copy).unwrap().as_ref(), &EMPTY);
            assert_eq!(DeleteMetaFile(copy), TRUE);
            assert_eq!(bytes.as_ref(), &EMPTY);
            let dc = CreateCompatibleDC(0);
            assert_eq!(DeleteMetaFile(dc), FALSE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn classic_metafile_bad_headers_record_sizes_and_termination() {
        unsafe {
            for (at, value) in [
                (0, 2),
                (2, 8),
                (5, 1),
                (6, 11),
                (6, 13),
                (12, 2),
                (18, 4),
                (18, 0),
                (22, 1),
            ] {
                let mut bytes = EMPTY;
                bytes[at] = value;
                assert_eq!(SetMetaFileBitsEx(24, bytes.as_ptr()), 0, "bad offset {at}");
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            }
            assert_eq!(SetMetaFileBitsEx(23, EMPTY.as_ptr()), 0);
            assert_eq!(SetMetaFileBitsEx(24, null()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(SetMetaFileBitsEx(u32::MAX, null()), 0);
            assert_eq!(GetMetaFileW(null()), 0);
        }
    }

    #[test]
    fn classic_metafile_vfs_copy_and_reload_cross_encoding() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "win32-classic-wmf-{}-{}",
            std::process::id(),
            crate::teb::thread_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\classic-wmf", &dir);
        let path = crate::strings::to_wide_z(r"Q:\classic-wmf\data.wmf");
        let ansi = c"Q:\\classic-wmf\\data.wmf".as_ptr().cast();
        unsafe {
            let h = SetMetaFileBitsEx(24, EMPTY.as_ptr());
            let saved = CopyMetaFileW(h, path.as_ptr());
            assert_ne!(saved, 0);
            assert_eq!(std::fs::read(dir.join("data.wmf")).unwrap(), EMPTY);
            let read = GetMetaFileA(ansi);
            assert_eq!(metafile_bits(read).unwrap().as_ref(), &EMPTY);
            let second = CopyMetaFileA(read, ansi);
            let wide = GetMetaFileW(path.as_ptr());
            assert_eq!(metafile_bits(wide).unwrap().as_ref(), &EMPTY);
            for handle in [h, saved, read, second, wide] {
                assert_eq!(DeleteMetaFile(handle), TRUE);
            }
            std::fs::write(dir.join("data.wmf"), &EMPTY[..21]).unwrap();
            assert_eq!(GetMetaFileW(path.as_ptr()), 0);
            std::fs::remove_file(dir.join("data.wmf")).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }
}
