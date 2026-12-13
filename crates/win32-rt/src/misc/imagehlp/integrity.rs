//! PE certificate table edits and digest callbacks. Adapted from Wine
//! 12.0-rc2 dlls/imagehlp/{integrity.c,imagehlp_main.c,tests/image.c}.
//! Copyright 1998 Patrik Stridvall, 2003 Mike McCormack, 2009 Owen Rudge
//! for CodeWeavers, 2008, 2010 Juan Lang, 2010 Andrey Turkin.
//! LGPL-2.1-or-later. The selective import ranges follow the Windows
//! expectations in tests/image.c for both 32-bit and 64-bit thunks.

use super::disk::{
    buffer, callback_ok, checksum, dword, finish, set_dword, Layout, Result, Snapshot, BAD_IMAGE,
    MAX_BYTES, TOO_LARGE,
};
use crate::kernel32::{file, time};
use crate::types::*;
use pe_image::consts::{IMAGE_DIRECTORY_ENTRY_SECURITY, IMAGE_SCN_CNT_CODE};
use std::ops::Range;
use std::ptr::null;

pub unsafe extern "win64" fn TouchFileTimes(handle: HANDLE, when: *const SYSTEMTIME) -> BOOL {
    let mut now = SYSTEMTIME::default();
    let calendar = if when.is_null() {
        time::GetSystemTime(&mut now);
        &now as *const SYSTEMTIME
    } else {
        if let Err(error) = buffer(when, std::mem::size_of::<SYSTEMTIME>(), false) {
            crate::teb::set_last_error(error);
            return FALSE;
        }
        when
    };
    let mut timestamp = FILETIME::from_u64(0);
    if time::SystemTimeToFileTime(calendar, &mut timestamp) == FALSE {
        return FALSE;
    }
    file::SetFileTime(handle, null(), null(), &timestamp)
}

fn align8(bytes: usize) -> usize {
    (bytes + 7) & !7
}

// Keep this in sync with the bounded read-side enumeration.
pub(super) const MAX_CERTS: usize = 128;

fn certificate_ranges(data: &[u8], layout: &Layout) -> Result<Vec<Range<usize>>> {
    let (at, size) = layout.directory(data, IMAGE_DIRECTORY_ENTRY_SECURITY)?;
    let (start, size) = (at as usize, size as usize);
    if start == 0 && size == 0 {
        return Ok(Vec::new());
    }
    if start < layout.raw_end
        || size < 8
        || start % 8 != 0
        || size % 8 != 0
        || start + size > data.len()
    {
        return Err(BAD_IMAGE);
    }
    // Never move an overlay or truncate data after the certificate table.
    if start + size != data.len() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut entries = Vec::new();
    let mut offset = start;
    while offset < data.len() {
        if entries.len() >= MAX_CERTS {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let length = dword(data, offset)? as usize;
        let end = offset + align8(length);
        if length < 8 || end > data.len() {
            return Err(BAD_IMAGE);
        }
        entries.push(offset..end);
        offset = end;
    }
    Ok(entries)
}

enum Edit {
    Add(Vec<u8>),
    Remove(usize),
}

fn edit_table(handle: HANDLE, edit: Edit) -> Result<u32> {
    let snapshot = Snapshot::read(handle, true)?;
    let layout = Layout::parse(&snapshot.bytes)?;
    let field = layout.field(IMAGE_DIRECTORY_ENTRY_SECURITY)?;
    let entries = certificate_ranges(&snapshot.bytes, &layout)?;
    let mut data = snapshot.stage()?;
    let start = entries.first().map_or(align8(data.len()), |r| r.start);
    let index = match edit {
        Edit::Add(certificate) => {
            if entries.len() >= MAX_CERTS {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let at = align8(data.len());
            let end = at + align8(certificate.len());
            if end > MAX_BYTES {
                return Err(TOO_LARGE);
            }
            data.try_reserve_exact(end - data.len())
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            data.resize(end, 0);
            data[at..at + certificate.len()].copy_from_slice(&certificate);
            entries.len()
        }
        Edit::Remove(index) => {
            let entry = entries.get(index).ok_or(err::ERROR_INVALID_PARAMETER)?;
            data.drain(entry.clone());
            index
        }
    };
    let len = data.len() - start;
    set_dword(&mut data, field, if len == 0 { 0 } else { start as u32 })?;
    set_dword(&mut data, field + 4, len as u32)?;
    checksum(&mut data, layout.nt)?;
    snapshot.commit(&data)?;
    Ok(index as u32)
}

unsafe fn add(handle: HANDLE, certificate: *const u8, index: *mut u32) -> Result<()> {
    if !index.is_null() {
        buffer(index, 4, true)?;
    }
    buffer(certificate, 8, false)?;
    let length = certificate.cast::<u32>().read_unaligned() as usize;
    if length < 8 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if length > MAX_BYTES {
        return Err(TOO_LARGE);
    }
    buffer(certificate, length, false)?;
    let mut copy = Vec::<u8>::new();
    copy.try_reserve_exact(length)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    copy.resize(length, 0);
    if !crate::crash::safe_read(certificate as u64, &mut copy)
        || dword(&copy, 0)? as usize != length
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let result = edit_table(handle, Edit::Add(copy))?;
    if !index.is_null() {
        index.write_unaligned(result);
    }
    Ok(())
}

pub unsafe extern "win64" fn ImageAddCertificate(
    handle: HANDLE,
    certificate: *const u8,
    index: *mut u32,
) -> BOOL {
    finish(add(handle, certificate, index))
}

pub unsafe extern "win64" fn ImageRemoveCertificate(handle: HANDLE, index: u32) -> BOOL {
    finish(edit_table(handle, Edit::Remove(index as usize)).map(|_| ()))
}

const DEBUG: u32 = 1;
const RESOURCES: u32 = 2;
const ALL_IMPORTS: u32 = 4;

// An import descriptor can live in .rdata and point to an IAT in
// .data. Collect the replaceable fields once, in file coordinates.
// Without an original lookup table the IAT itself names the imports.
fn bound_fields(layout: &Layout, data: &[u8]) -> Result<Vec<Range<usize>>> {
    let imports = layout.imports(data)?;
    let mut skip = Vec::new();
    for import in &imports {
        skip.push(import.descriptor + 4..import.descriptor + 12);
        if import.iat != import.lookup {
            skip.push(import.iat.clone());
        }
    }
    skip.sort_unstable_by_key(|r| r.start);
    if skip.windows(2).any(|w| w[0].end > w[1].start) {
        return Err(BAD_IMAGE);
    }
    let overlaps = |range: Range<usize>| {
        let next = skip.partition_point(|r| r.end <= range.start);
        skip.get(next).is_some_and(|r| r.start < range.end)
    };
    for import in imports {
        if overlaps(import.lookup)
            || overlaps(import.descriptor..import.descriptor + 4)
            || overlaps(import.descriptor + 12..import.descriptor + 20)
        {
            return Err(BAD_IMAGE);
        }
    }
    Ok(skip)
}

fn static_data(
    section: Range<usize>,
    skip: &[Range<usize>],
    result: &mut Vec<Range<usize>>,
) -> Result<usize> {
    let first = skip.partition_point(|r| r.end <= section.start);
    let mut consumed = 0;
    let mut cursor = section.start;
    for omitted in &skip[first..] {
        if omitted.start >= section.end {
            break;
        }
        if omitted.start < cursor || omitted.end > section.end {
            return Err(BAD_IMAGE);
        }
        if cursor < omitted.start {
            result.push(cursor..omitted.start);
        }
        cursor = omitted.end;
        consumed += 1;
    }
    if cursor < section.end {
        result.push(cursor..section.end);
    }
    Ok(consumed)
}

fn digest_plan(data: &mut [u8], level: u32) -> Result<Vec<Range<usize>>> {
    let layout = Layout::parse(data)?;
    for field in [8, 56, 64] {
        set_dword(data, layout.nt + 24 + field, 0)?;
    }
    let mut result = vec![
        0..layout.nt,
        layout.nt..layout.table.start,
        layout.table.clone(),
    ];
    result.extend(
        layout
            .sections
            .iter()
            .filter(|s| s.flags & IMAGE_SCN_CNT_CODE != 0)
            .map(|s| s.raw.clone()),
    );
    let skip = if level & ALL_IMPORTS == 0 {
        bound_fields(&layout, data)?
    } else {
        Vec::new()
    };
    let mut consumed = 0;
    for (name, required) in [
        (b".data\0\0\0", 0),
        (b".rdata\0\0", 0),
        (b".idata\0\0", 0),
        (b".rsrc\0\0\0", RESOURCES),
        (b".debug\0\0", DEBUG),
    ] {
        if required != 0 && level & required == 0 {
            continue;
        }
        for s in layout
            .sections
            .iter()
            .filter(|s| &s.name == name && s.flags & IMAGE_SCN_CNT_CODE == 0)
        {
            if required == 0 {
                consumed += static_data(s.raw.clone(), &skip, &mut result)?;
            } else {
                result.push(s.raw.clone());
            }
        }
    }
    // Do not silently skip ranges in a header, code or custom section.
    if consumed != skip.len() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    result.retain(|span| !span.is_empty());
    Ok(result)
}

unsafe fn digest(handle: HANDLE, level: u32, callback: LPCVOID, context: LPVOID) -> Result<()> {
    if handle.is_null() || !callback_ok(callback) || level & !(DEBUG | RESOURCES | ALL_IMPORTS) != 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut data = Snapshot::read(handle, false)?.bytes;
    let ranges = digest_plan(&mut data, level).map_err(|error| {
        if error == BAD_IMAGE {
            err::ERROR_INVALID_PARAMETER
        } else {
            error
        }
    })?;
    for span in ranges {
        if !callback_ok(callback) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let result = crate::call_guest8(
            callback as usize,
            context as u64,
            data.as_mut_ptr().add(span.start) as u64,
            span.len() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if result == FALSE {
            // Do not swallow callback cancellation or its last error.
            return Err(crate::teb::last_error());
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn ImageGetDigestStream(
    handle: HANDLE,
    level: DWORD,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(digest(handle, level, callback, context))
}

#[cfg(test)]
mod tests {
    use super::super::disk::tests::{image, imported, put, Fixture, NAME, NT, OPT};
    use super::*;
    use crate::kernel32::threads::CloseHandle;
    use crate::teb;
    use std::ptr::null_mut;

    #[test]
    fn certificate_round_trip_compacts_preserves_seek_and_recalculates_checksum() {
        use super::super::{file_checksums, ImageEnumerateCertificates, ImageGetCertificateData};
        let fixture = Fixture::new();
        for pe64 in [false, true] {
            let data = image(pe64);
            fixture.put(&data);
            let file = file::create_file(NAME, 0xc000_0000, 3, 0).unwrap();
            let cert = [0xabu8, 11, 0, 0, 0, 0, 2, 2, 0, 1, 2, 3];
            let other = [8u8, 0, 0, 0, 0, 1, 1, 0];
            let mut out = [0xabu8; 6];
            unsafe {
                assert_eq!(file::SetFilePointerEx(file, 0x42, null_mut(), 0), TRUE);
                let index = out.as_mut_ptr().add(1).cast();
                assert_eq!(ImageAddCertificate(file, cert.as_ptr().add(1), index), TRUE);
                assert_eq!(out, [0xab, 0, 0, 0, 0, 0xab]);
                assert_eq!(ImageAddCertificate(file, other.as_ptr(), index), TRUE);
                assert_eq!(out, [0xab, 1, 0, 0, 0, 0xab]);
                let mut count = 99;
                assert_eq!(
                    ImageEnumerateCertificates(file, 0xff, &mut count, null_mut(), 0),
                    TRUE
                );
                assert_eq!(count, 2);
                let added = fixture.get();
                assert_eq!(added.len(), data.len() + 24);
                assert_eq!(&added[0x60b..0x610], &[0; 5]);
                assert_eq!(ImageRemoveCertificate(file, 2), FALSE);
                assert_eq!(fixture.get(), added);
                assert_eq!(ImageRemoveCertificate(file, 0), TRUE);
                let mut read = [0u8; 8];
                let mut size = 8;
                assert_eq!(
                    ImageGetCertificateData(file, 0, read.as_mut_ptr(), &mut size),
                    TRUE
                );
                assert_eq!(read, other);
                assert_eq!(ImageRemoveCertificate(file, 0), TRUE);
                assert_eq!(ImageRemoveCertificate(file, 0), FALSE);
                let mut end = fixture.get();
                assert_eq!(end.len(), data.len());
                let object = file::get_file(file).unwrap();
                let (stored, calculated) = file_checksums(object.file()).unwrap();
                assert_eq!(stored, calculated);
                put(&mut end, OPT + 64, 0xabcd);
                assert_eq!(end, data);
                let mut offset = 0;
                assert_eq!(file::SetFilePointerEx(file, 0, &mut offset, 1), TRUE);
                assert_eq!(offset, 0x42);
                CloseHandle(file);
            }
        }
    }

    #[test]
    fn certificate_edit_and_time_failures_preserve_data_and_output_index() {
        let fixture = Fixture::new();
        let mut data = image(true);
        let field = OPT + 112 + 4 * 8;
        put(&mut data, field, 0x600);
        put(&mut data, field + 4, 8);
        data.extend_from_slice(&[8, 0, 0, 0, 0, 2, 2, 0]);
        data.push(19);
        fixture.put(&data);
        let cert = [8u8, 0, 0, 0, 0, 1, 1, 0];
        let mut index = u32::MAX;
        let time = SYSTEMTIME {
            wYear: 2024,
            wMonth: 2,
            wDay: 29,
            wHour: 18,
            ..Default::default()
        };
        unsafe {
            let handle = file::create_file(NAME, 0x8000_0000, 3, 0).unwrap();
            assert_eq!(
                ImageAddCertificate(handle, cert.as_ptr(), &mut index),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(TouchFileTimes(handle, &time), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            CloseHandle(handle);
            let handle = file::create_file(NAME, 0xc000_0000, 3, 0).unwrap();
            assert_eq!(
                ImageAddCertificate(handle, cert.as_ptr(), &mut index),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(ImageRemoveCertificate(handle, 0), FALSE);
            assert_eq!(ImageAddCertificate(handle, null(), &mut index), FALSE);
            assert_eq!(
                ImageAddCertificate(handle, [0; 8].as_ptr(), &mut index),
                FALSE
            );
            assert_eq!(index, u32::MAX);
            let mut odd = [0u8; 18];
            let p = odd.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            p.write_unaligned(time);
            assert_eq!(TouchFileTimes(handle, p), TRUE);
            let mut expected = FILETIME::from_u64(0);
            assert_eq!(time::SystemTimeToFileTime(&time, &mut expected), TRUE);
            let invalid = SYSTEMTIME { wDay: 30, ..time };
            assert_eq!(TouchFileTimes(handle, &invalid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut actual = FILETIME::from_u64(0);
            assert_eq!(
                file::GetFileTime(handle, null_mut(), null_mut(), &mut actual),
                TRUE
            );
            assert_eq!(actual.to_u64(), expected.to_u64());
            assert_eq!(TouchFileTimes(handle, null()), TRUE);
            assert_eq!(fixture.get(), data);
            CloseHandle(handle);
        }
    }

    #[test]
    fn selective_digest_follows_split_and_merged_imports() {
        for pe64 in [false, true] {
            let mut data = imported(pe64);
            let layout = Layout::parse(&data).unwrap();
            let table = layout.table.start;
            let width = layout.width();
            data[table..table + 8].copy_from_slice(b".data\0\0\0");
            data[table + 40..table + 48].copy_from_slice(b".rdata\0\0");
            put(&mut data, table + 36, 0x4000_0040);
            put(&mut data, 0x410, 0x1040);
            data[0x240..0x240 + width * 2].fill(0);
            put(&mut data, 0x240, 0x2060);
            let ranges = digest_plan(&mut data, 0).unwrap();
            assert_eq!(
                &ranges[3..],
                &[
                    0x200..0x240,
                    0x240 + width * 2..0x400,
                    0x400..0x404,
                    0x40c..0x600
                ]
            );
            let full = digest_plan(&mut data, ALL_IMPORTS).unwrap();
            assert_eq!(&full[3..], &[0x200..0x400, 0x400..0x600]);

            // A shared IAT/lookup table names imports, so keep its bytes.
            put(&mut data, 0x400, 0);
            let shared = digest_plan(&mut data, 0).unwrap();
            assert_eq!(&shared[3..], &[0x200..0x400, 0x400..0x404, 0x40c..0x600]);

            put(&mut data, 0x400, 0x2028);
            put(&mut data, 0x410, 0x2029);
            assert_eq!(digest_plan(&mut data, 0), Err(BAD_IMAGE));
            put(&mut data, 0x410, 0x1040);
            put(&mut data, table + 36, 0x4000_0020);
            assert_eq!(digest_plan(&mut data, 0), Err(err::ERROR_NOT_SUPPORTED));
        }
    }

    #[test]
    fn digests_skip_only_bound_fields_and_stop_at_first_callback_rejection() {
        #[derive(Default)]
        struct Output {
            lengths: Vec<u32>,
            stop: usize,
            normalized: bool,
        }
        unsafe extern "win64" fn collect(ctx: LPVOID, bytes: *mut u8, len: u32) -> BOOL {
            let state = &mut *ctx.cast::<Output>();
            state.lengths.push(len);
            if state.lengths.len() == 2 {
                let data = std::slice::from_raw_parts(bytes, len as usize);
                state.normalized = [32, 80, 88].iter().all(|&at| dword(data, at) == Ok(0));
            }
            bytes.write(0xab);
            if state.lengths.len() == state.stop {
                teb::set_last_error(1223);
                return FALSE;
            }
            TRUE
        }
        let fixture = Fixture::new();
        for pe64 in [false, true] {
            let mut data = imported(pe64);
            fixture.put(&data);
            let f = file::create_file(NAME, 0x8000_0000, 3, 0).unwrap();
            let mut output = Output::default();
            let ctx = std::ptr::addr_of_mut!(output).cast();
            unsafe {
                let cb = collect as LPCVOID;
                crate::register_native_va(cb as u64, cb as usize);
                assert_eq!(ImageGetDigestStream(f, 0, null(), ctx), FALSE);
                assert_eq!(ImageGetDigestStream(f, 8, cb, ctx), FALSE);
                assert_eq!(ImageGetDigestStream(f, 0, cb, ctx), TRUE);
                let nt_bytes = if pe64 { 264 } else { 248 };
                let iat = if pe64 { 56 } else { 48 };
                let after = if pe64 { 72 } else { 56 };
                assert_eq!(
                    output.lengths,
                    [NT as u32, nt_bytes, 80, 512, 4, iat - 12, 512 - after]
                );
                assert!(output.normalized);
                output.lengths.clear();
                assert_eq!(ImageGetDigestStream(f, ALL_IMPORTS, cb, ctx), TRUE);
                assert_eq!(output.lengths, [NT as u32, nt_bytes, 80, 512, 512]);
                output.lengths.clear();
                output.stop = 4;
                assert_eq!(ImageGetDigestStream(f, 0, cb, ctx), FALSE);
                assert_eq!(teb::last_error(), 1223);
                assert_eq!(output.lengths.len(), 4);
                assert_eq!(fixture.get(), data);
                CloseHandle(f);
            }
            put(&mut data, 0x410, 0xffff_fff0);
            assert!(digest_plan(&mut data, 0).is_err());
        }
    }
}
