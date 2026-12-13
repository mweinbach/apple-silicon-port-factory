//! Enhanced metafile handles and record access. Adapted from Wine 12.0-rc2
//! dlls/gdi32/enhmetafile.c, Copyright 1998 Douglas Ridgway, 1999 Huw D M Davies.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! HENHMETAFILE and HMETAFILE are distinct GDI types. Immutable snapshots
//! survive deletion during callbacks. Validate advertised lengths before
//! accessing variable fields, including those beyond ENHMETAHEADER3.

use super::{objs, wmf::File, Obj, NEXT};
use crate::types::{err, BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use crate::user32::guest;
use std::sync::{atomic::Ordering, Arc};

mod server;
pub(super) use server::ServerMetaFile;
pub(crate) use server::{create_server_metafile, get_server_metafile_bits};
pub use server::{
    GdiConvertEnhMetaFile, GdiConvertMetaFilePict, GdiCreateLocalEnhMetaFile,
    GdiCreateLocalMetaFilePict,
};

mod play;
pub use play::{EnumEnhMetaFile, PlayEnhMetaFile, PlayEnhMetaFileRecord};

mod record;
pub(super) use record::Recorder;
pub use record::{
    CloseEnhMetaFile, CloseMetaFile, CreateEnhMetaFileA, CreateEnhMetaFileW, CreateMetaFileA,
    CreateMetaFileW, GdiComment,
};

mod convert;
pub(crate) use convert::emf_to_wmf_bits;
pub use convert::{GetWinMetaFileBits, SetWinMetaFileBits};

const HEADER: usize = 88;
const LIMIT: usize = 64 * 1024 * 1024;
const BAD: u32 = err::ERROR_INVALID_DATA;
const NO_MEMORY: u32 = err::ERROR_NOT_ENOUGH_MEMORY;
const GDI_ERROR: u32 = u32::MAX;

fn fail(code: u32) -> usize {
    if code != 0 {
        crate::teb::set_last_error(code);
    }
    0
}

fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn declared_len(bytes: &[u8]) -> Result<usize, u32> {
    if bytes.len() < HEADER || dword(bytes, 0) != 1 {
        return Err(BAD);
    }
    let len = dword(bytes, 48) as usize;
    // Wine's test_SetEnhMetaFileBits observes an unchanged LastError for
    // bad signatures and non-DWORD-aligned sizes.
    if dword(bytes, 40) != 0x464d_4520 || len & 3 != 0 {
        return Err(0);
    }
    let size = dword(bytes, 4) as usize;
    if !(HEADER..=LIMIT).contains(&len)
        || !(HEADER..=len).contains(&size)
        || size & 3 != 0
        || dword(bytes, 56) as u16 == 0
    {
        return Err(BAD);
    }
    let count = dword(bytes, 60) as usize;
    let offset = dword(bytes, 64) as usize;
    if count != 0
        && (offset < HEADER || offset & 1 != 0 || offset > size || count > (size - offset) / 2)
    {
        return Err(BAD);
    }
    Ok(len)
}

// Header-only objects can be copied or inspected (Wine's XP tests).
// If there are further records, require a well-framed stream and EOF.
// Playback and GDI+ separately validate command-specific payloads.
pub(crate) fn validated_emf_len(bytes: &[u8]) -> Result<usize, u32> {
    let len = declared_len(bytes)?;
    let file = bytes.get(..len).ok_or(BAD)?;
    let mut offset = dword(file, 4) as usize;
    if offset == len {
        return Ok(len);
    }
    let mut n = 1;
    while offset < len {
        let head = file.get(offset..offset + 8).ok_or(BAD)?;
        let kind = dword(head, 0);
        let size = dword(head, 4) as usize;
        if kind <= 1 || size < 8 || size & 3 != 0 || size > len - offset {
            return Err(BAD);
        }
        let rec = &file[offset..offset + size];
        offset += size;
        n += 1;
        if kind == 14 {
            if size < 20 || offset != len || n != dword(file, 52) {
                return Err(BAD);
            }
            let count = dword(rec, 8) as usize;
            let pal = dword(rec, 12) as usize;
            if count != 0
                && (pal < 16 || pal & 3 != 0 || pal > size - 4 || count > (size - 4 - pal) / 4)
            {
                return Err(BAD);
            }
            return Ok(len);
        }
        if kind == 70 && (size < 12 || dword(rec, 8) as usize > size - 12) {
            return Err(BAD);
        }
    }
    Err(BAD)
}

pub(crate) fn enhanced_metafile_bits(hmf: usize) -> Option<Arc<Vec<u8>>> {
    match objs().lock().unwrap().get(&hmf) {
        Some(Obj::EnhMetaFile(stream)) => Some(stream.clone()),
        _ => {
            fail(err::ERROR_INVALID_HANDLE);
            None
        }
    }
}

fn publish(bytes: Arc<Vec<u8>>) -> usize {
    let mut table = objs().lock().unwrap();
    if table.try_reserve(1).is_err() {
        return fail(NO_MEMORY);
    }
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    table.insert(h, Obj::EnhMetaFile(bytes));
    h
}

pub(crate) fn create_enhanced_metafile(bytes: Arc<Vec<u8>>) -> usize {
    match validated_emf_len(&bytes) {
        Ok(n) if n == bytes.len() => publish(bytes),
        Ok(_) => fail(BAD),
        Err(e) => fail(e),
    }
}

pub unsafe extern "win64" fn SetEnhMetaFileBits(size: u32, src: *const u8) -> usize {
    let size = size as usize;
    if !(HEADER..=LIMIT).contains(&size) {
        return fail(BAD);
    }
    if !guest::valid(src as usize, size, false) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        return fail(NO_MEMORY);
    }
    bytes.extend_from_slice(std::slice::from_raw_parts(src, size));
    match validated_emf_len(&bytes) {
        Ok(n) => {
            bytes.truncate(n);
            publish(Arc::new(bytes))
        }
        Err(e) => fail(e),
    }
}

unsafe fn output(bytes: &[u8], count: u32, dst: *mut u8) -> u32 {
    if dst.is_null() {
        return bytes.len() as u32;
    }
    let n = (count as usize).min(bytes.len());
    if n != 0 {
        if !guest::valid(dst as usize, n, true) {
            return fail(err::ERROR_NOACCESS) as u32;
        }
        std::ptr::copy(bytes.as_ptr(), dst, n);
    }
    n as u32
}

pub unsafe extern "win64" fn GetEnhMetaFileBits(hmf: usize, size: u32, dst: *mut u8) -> u32 {
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return 0;
    };
    output(&bits, size, dst)
}

pub unsafe extern "win64" fn GetEnhMetaFileHeader(hmf: usize, size: u32, dst: *mut u8) -> u32 {
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return 0;
    };
    output(&bits[..dword(&bits, 4) as usize], size, dst)
}

fn description(bits: &[u8]) -> &[u8] {
    let count = dword(bits, 60) as usize;
    if count == 0 {
        return &[];
    }
    let offset = dword(bits, 64) as usize;
    &bits[offset..offset + 2 * count]
}

pub unsafe extern "win64" fn GetEnhMetaFileDescriptionW(
    hmf: usize,
    chars: u32,
    dst: LPWSTR,
) -> u32 {
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return 0;
    };
    let units = description(&bits);
    if chars == 0 || dst.is_null() {
        return (units.len() / 2) as u32;
    }
    output(units, chars.saturating_mul(2), dst.cast()) / 2
}

pub unsafe extern "win64" fn GetEnhMetaFileDescriptionA(hmf: usize, chars: u32, dst: LPSTR) -> u32 {
    use crate::kernel32::string::{encode_utf16_to_cp, resolve_cp};
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return 0;
    };
    let data = description(&bits);
    if data.is_empty() {
        return 0;
    }
    let wide: Vec<_> = data
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let (bytes, _) = match encode_utf16_to_cp(resolve_cp(0), &wide, None) {
        Ok(v) => v,
        Err(e) => return fail(e) as u32,
    };
    if chars == 0 {
        return bytes.len() as u32;
    }
    output(&bytes, chars, dst)
}

pub unsafe extern "win64" fn GetEnhMetaFilePaletteEntries(
    hmf: usize,
    count: u32,
    dst: *mut u8,
) -> u32 {
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return GDI_ERROR;
    };
    let advertised = dword(&bits, 68);
    if advertised == 0 || dst.is_null() {
        return advertised;
    }
    let mut at = dword(&bits, 4) as usize;
    while at < bits.len() {
        let rec = &bits[at..];
        if dword(rec, 0) == 14 {
            if advertised != dword(rec, 8) {
                break;
            }
            let n = count.min(advertised);
            let offset = dword(rec, 12) as usize;
            if n == 0 || output(&rec[offset..], n * 4, dst) == n * 4 {
                return n;
            }
            return GDI_ERROR;
        }
        at += dword(rec, 4) as usize;
    }
    fail(BAD);
    GDI_ERROR
}

pub unsafe extern "win64" fn GetEnhMetaFilePixelFormat(hmf: usize, size: u32, dst: *mut u8) -> u32 {
    let Some(bits) = enhanced_metafile_bits(hmf) else {
        return GDI_ERROR;
    };
    let head = &bits[..dword(&bits, 4) as usize];
    // In the original 88-byte header these fields can be text.
    if head.len() < 100 || (dword(head, 60) != 0 && dword(head, 64) < 100) {
        return 0;
    }
    let len = dword(head, 88);
    if len == 0 {
        return 0;
    }
    let at = dword(head, 92) as usize;
    if at < 100 || at > head.len() || len as usize > head.len() - at {
        fail(BAD);
        return GDI_ERROR;
    }
    // Microsoft Learn GetEnhMetaFilePixelFormat specifies no partial writes.
    if size >= len && !dst.is_null() && output(&head[at..], len, dst) != len {
        return GDI_ERROR;
    }
    len
}

pub unsafe extern "win64" fn DeleteEnhMetaFile(hmf: usize) -> BOOL {
    let mut table = objs().lock().unwrap();
    if !matches!(table.get(&hmf), Some(Obj::EnhMetaFile(_))) {
        fail(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let old = table.remove(&hmf);
    drop(table);
    drop(old);
    TRUE
}

unsafe fn load(name: *const u8, ansi: bool) -> usize {
    let Some(file) = File::open(name, ansi, false) else {
        return 0;
    };
    let mut bytes = vec![0; HEADER];
    if !file.read(&mut bytes) {
        return 0;
    }
    let len = match declared_len(&bytes) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if bytes.try_reserve_exact(len - HEADER).is_err() {
        return fail(NO_MEMORY);
    }
    bytes.resize(len, 0);
    if len != HEADER && !file.read(&mut bytes[HEADER..]) {
        return 0;
    }
    create_enhanced_metafile(Arc::new(bytes))
}

unsafe fn copy(hmf: usize, name: *const u8, ansi: bool) -> usize {
    let Some(bytes) = enhanced_metafile_bits(hmf) else {
        return 0;
    };
    if !name.is_null() {
        let Some(file) = File::open(name, ansi, true) else {
            return 0;
        };
        if !file.write(&bytes) {
            return 0;
        }
    }
    publish(bytes)
}

pub unsafe extern "win64" fn GetEnhMetaFileA(name: LPCSTR) -> usize {
    load(name, true)
}
pub unsafe extern "win64" fn GetEnhMetaFileW(name: LPCWSTR) -> usize {
    load(name.cast(), false)
}
pub unsafe extern "win64" fn CopyEnhMetaFileA(hmf: usize, name: LPCSTR) -> usize {
    copy(hmf, name, true)
}
pub unsafe extern "win64" fn CopyEnhMetaFileW(hmf: usize, name: LPCWSTR) -> usize {
    copy(hmf, name.cast(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{DeleteMetaFile, DeleteObject, GetObjectType};
    use std::ptr::{null, null_mut};

    fn put(bytes: &mut [u8], offset: usize, v: u32) {
        bytes[offset..offset + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn sample() -> Vec<u8> {
        let mut b = vec![0; 188];
        for (offset, value) in [
            (0, 1),
            (4, 160),
            (32, 2540),
            (36, 2540),
            (40, 0x464d4520),
            (44, 0x10000),
            (48, 188),
            (52, 2),
            (56, 1),
            (60, 5),
            (64, 108),
            (68, 2),
            (72, 960),
            (76, 960),
            (80, 254),
            (84, 254),
            (88, 40),
            (92, 120),
            (96, 1),
            (120, 0x10028),
            (160, 14),
            (164, 28),
            (168, 2),
            (172, 16),
            (176, 0x102030),
            (180, 0x405060),
            (184, 28),
        ] {
            put(&mut b, offset, value);
        }
        b[108] = b'A';
        b[112] = b'B';
        b
    }

    #[test]
    fn enhanced_bits_metadata_and_copies_are_independent_handles() {
        unsafe {
            let mut input = vec![0x55];
            input.extend_from_slice(&sample());
            let h = SetEnhMetaFileBits(188, input.as_ptr().add(1));
            assert_ne!(h, 0);
            input.fill(0);
            assert_eq!(GetObjectType(h), 13);
            assert_eq!(DeleteMetaFile(h), FALSE);
            assert_eq!(DeleteObject(h), FALSE);
            assert_eq!(GetEnhMetaFileBits(h, 0, null_mut()), 188);
            assert_eq!(GetEnhMetaFileHeader(h, 0, null_mut()), 160);
            let mut dst = [0x55u8; 190];
            let p = dst.as_mut_ptr().add(1);
            assert_eq!(GetEnhMetaFileHeader(h, 3, p), 3);
            assert_eq!(&dst[..5], &[0x55, 1, 0, 0, 0x55]);
            assert_eq!(GetEnhMetaFileDescriptionW(h, 0, null_mut()), 5);
            assert_eq!(GetEnhMetaFileDescriptionW(h, 3, p.cast()), 3);
            assert_eq!(&dst[..8], &[0x55, b'A', 0, 0, 0, b'B', 0, 0x55]);
            assert_eq!(GetEnhMetaFileDescriptionA(h, 10, p), 5);
            assert_eq!(&dst[1..6], b"A\0B\0\0");
            assert_eq!(GetEnhMetaFilePaletteEntries(h, 0, null_mut()), 2);
            assert_eq!(GetEnhMetaFilePaletteEntries(h, 1, p), 1);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x102030);
            dst.fill(0x55);
            assert_eq!(GetEnhMetaFilePixelFormat(h, 39, p), 40);
            assert_eq!(dst, [0x55; 190]);
            assert_eq!(GetEnhMetaFilePixelFormat(h, 40, p), 40);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x10028);
            assert_eq!(dst[41], 0x55);
            let copy = CopyEnhMetaFileW(h, null());
            assert_ne!(copy, h);
            assert_eq!(DeleteEnhMetaFile(h), TRUE);
            assert_eq!(DeleteEnhMetaFile(h), FALSE);
            assert_eq!(GetEnhMetaFileBits(h, 188, p), 0);
            assert_eq!(GetEnhMetaFileBits(copy, 189, p), 188);
            assert_eq!(&dst[1..189], sample().as_slice());
            assert_eq!((dst[0], dst[189]), (0x55, 0x55));
            assert_eq!(DeleteEnhMetaFile(copy), TRUE);
        }
    }

    #[test]
    fn enhanced_header_only_and_malformed_records() {
        unsafe {
            let mut b = sample();
            put(&mut b, 48, 160);
            put(&mut b, 52, 0);
            let h = SetEnhMetaFileBits(160, b.as_ptr());
            assert_ne!(h, 0);
            assert_eq!(DeleteEnhMetaFile(h), TRUE);
            for (at, v) in [
                (0, 4),
                (4, 0),
                (4, 200),
                (40, 0),
                (48, 189),
                (52, 3),
                (56, 0),
                (60, 0xffff_ffff),
                (64, 159),
                (164, 8),
                (168, 3),
                (172, 20),
            ] {
                let mut b = sample();
                put(&mut b, at, v);
                crate::teb::set_last_error(0x123456);
                assert_eq!(SetEnhMetaFileBits(188, b.as_ptr()), 0, "field {at}");
                assert_eq!(
                    crate::teb::last_error(),
                    if matches!(at, 40 | 48) { 0x123456 } else { BAD }
                );
            }
            assert_eq!(SetEnhMetaFileBits(108, null()), 0);
            assert_eq!(GetEnhMetaFilePixelFormat(0, 0, null_mut()), GDI_ERROR);
            assert_eq!(GetEnhMetaFilePaletteEntries(0, 0, null_mut()), GDI_ERROR);
        }
    }
}
