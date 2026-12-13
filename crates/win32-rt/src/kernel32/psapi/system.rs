//! Win64 PSAPI system snapshots. Providers expose the same guest process,
//! module and performance records as NtQuerySystemInformation.
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/debug.c (Copyright 1999
//! Alexandre Julliard), include/psapi.h (Copyright 1998 Patrik Stridvall)
//! and dlls/psapi/tests/psapi_main.c (Copyright 2005 Felix Nawothnig,
//! 2012 Dmitry Timoshkov). SPDX-License-Identifier: LGPL-2.1-or-later

use super::{fail, ntdll, strings};
use crate::kernel32::{guest, threadpool};
use crate::types::{err, BOOL, LPCVOID, LPSTR, LPVOID, LPWSTR, TRUE};

unsafe fn system(class: u32, mut size: usize) -> Result<Vec<u8>, u32> {
    // Grow only in response to a larger size, never expose a partially
    // filled NT buffer, and keep any embedded pointer in its original Vec.
    loop {
        let mut data = Vec::new();
        data.try_reserve_exact(size)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        data.resize(size, 0);
        let mut used = 0;
        let status =
            ntdll::NtQuerySystemInformation(class, data.as_mut_ptr(), size as u32, &mut used);
        if status == ntdll::STATUS_INFO_LENGTH_MISMATCH && (used as usize) > size {
            size = used as usize;
            continue;
        }
        if status != 0 {
            return Err(ntdll::RtlNtStatusToDosError(status));
        }
        if used as usize > size {
            return Err(err::ERROR_BAD_LENGTH);
        }
        data.truncate(used as usize);
        return Ok(data);
    }
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn performance(basic: &[u8], perf: &[u8], mut processes: &[u8]) -> Result<[u8; 104], u32> {
    if basic.len() < 16 || perf.len() < 120 {
        return Err(err::ERROR_BAD_LENGTH);
    }
    let mut result = [0u8; 104];
    result[..4].copy_from_slice(&104u32.to_le_bytes());
    let paged = word(perf, 112) as u64;
    let nonpaged = word(perf, 116) as u64;
    let sizes = [
        word(perf, 48) as u64,
        word(perf, 52) as u64,
        word(perf, 56) as u64,
        word(basic, 12) as u64,
        word(perf, 44) as u64,
        0, // Wine reports no independent kernel file cache.
        paged + nonpaged,
        paged,
        nonpaged,
        word(basic, 8) as u64,
    ];
    for (dst, value) in result[8..88].chunks_exact_mut(8).zip(sizes) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    let (mut handles, mut count, mut threads) = (0u32, 0u32, 0u32);
    loop {
        if processes.len() < 100 {
            return Err(err::ERROR_BAD_LENGTH);
        }
        handles = handles.saturating_add(word(processes, 96));
        threads = threads.saturating_add(word(processes, 4));
        count += 1;
        let next = word(processes, 0) as usize;
        if next == 0 {
            break;
        }
        if next < 100 || next > processes.len() {
            return Err(err::ERROR_BAD_LENGTH);
        }
        processes = &processes[next..];
    }
    result[88..92].copy_from_slice(&handles.to_le_bytes());
    result[92..96].copy_from_slice(&count.to_le_bytes());
    result[96..100].copy_from_slice(&threads.to_le_bytes());
    Ok(result)
}

pub unsafe extern "win64" fn K32GetPerformanceInfo(info: LPVOID, size: u32) -> BOOL {
    if size < 104 {
        return fail(err::ERROR_BAD_LENGTH);
    }
    if !guest::writable(info, 104) {
        return fail(err::ERROR_NOACCESS);
    }
    let query = || {
        let basic = system(0, 64)?;
        let perf = system(2, 312)?;
        let processes = system(5, 256)?;
        guest::write(info, &performance(&basic, &perf, &processes)?)
    };
    query().map_or_else(fail, |_| TRUE)
}

fn modules(data: &[u8]) -> Result<impl Iterator<Item = (usize, &[u8])>, u32> {
    const RECORD: usize = 296;
    if data.len() < 8 {
        return Err(err::ERROR_BAD_LENGTH);
    }
    let size = word(data, 0) as usize * RECORD;
    let rows = data.get(8..8 + size).ok_or(err::ERROR_BAD_LENGTH)?;
    Ok(rows.chunks_exact(RECORD).map(|row| {
        let base = usize::from_le_bytes(row[16..24].try_into().unwrap());
        let path = &row[40..];
        let len = path.iter().position(|&b| b == 0).unwrap_or(path.len());
        (base, &path[..len])
    }))
}

pub unsafe extern "win64" fn K32EnumDeviceDrivers(
    bases: *mut LPVOID,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    if !guest::writable(needed, 4) {
        return fail(err::ERROR_NOACCESS);
    }
    let query = || {
        let data = system(11, 304)?;
        let mut entries = Vec::new();
        let mut required = 0u32;
        for (base, _) in modules(&data)? {
            required += 8;
            if required <= capacity {
                entries.extend_from_slice(&base.to_le_bytes());
            }
        }
        // Preserve masked NULL bases as provided by the guest kernel.
        guest::write(bases, &entries)?;
        guest::write(needed, &required.to_le_bytes())
    };
    query().map_or_else(fail, |_| TRUE)
}

unsafe fn driver_name(
    data: &[u8],
    base: usize,
    out: *mut u8,
    capacity: u32,
    path: bool,
    wide: bool,
) -> Result<u32, u32> {
    if capacity == 0 {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let (_, file) = modules(data)?
        .find(|&(address, _)| base != 0 && address == base)
        .ok_or(err::ERROR_INVALID_ADDRESS)?;
    let name = if path {
        file
    } else {
        file.rsplit(|&b| b == b'\\').next().unwrap_or(file)
    };
    if name.is_empty() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let (mut value, width) = if wide {
        (
            String::from_utf8_lossy(name)
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
            2,
        )
    } else {
        (name.to_vec(), 1)
    };
    let len = (value.len() / width).min(capacity as usize);
    value.resize(((len + 1).min(capacity as usize)) * width, 0);
    guest::write(out, &value)?;
    Ok(len as u32)
}

unsafe fn get_name(base: LPVOID, out: *mut u8, capacity: u32, path: bool, wide: bool) -> u32 {
    match system(11, 304).and_then(|d| driver_name(&d, base as usize, out, capacity, path, wide)) {
        Ok(n) => n,
        Err(e) => {
            crate::teb::set_last_error(e);
            0
        }
    }
}

pub unsafe extern "win64" fn K32GetDeviceDriverBaseNameA(
    base: LPVOID,
    out: LPSTR,
    size: u32,
) -> u32 {
    get_name(base, out, size, false, false)
}

pub unsafe extern "win64" fn K32GetDeviceDriverBaseNameW(
    base: LPVOID,
    out: LPWSTR,
    size: u32,
) -> u32 {
    get_name(base, out.cast(), size, false, true)
}

pub unsafe extern "win64" fn K32GetDeviceDriverFileNameA(
    base: LPVOID,
    out: LPSTR,
    size: u32,
) -> u32 {
    get_name(base, out, size, true, false)
}

pub unsafe extern "win64" fn K32GetDeviceDriverFileNameW(
    base: LPVOID,
    out: LPWSTR,
    size: u32,
) -> u32 {
    get_name(base, out.cast(), size, true, true)
}

// SYSTEM_PAGEFILE_INFORMATION contains a counted UNICODE_STRING, unlike
// the null-terminated name passed to PENUM_PAGE_FILE_CALLBACK. Validate
// each returned span inside the provider buffer before converting it.
fn visit_pagefiles(
    data: &[u8],
    mut visit: impl FnMut([u64; 4], &[u16]) -> bool,
) -> Result<(), u32> {
    let mut rest = data;
    while !rest.is_empty() {
        if rest.len() < 32 {
            return Err(err::ERROR_BAD_LENGTH);
        }
        let next = word(rest, 0) as usize;
        if next != 0 && (next < 32 || next >= rest.len()) {
            return Err(err::ERROR_BAD_LENGTH);
        }
        let info = [
            32u64,
            word(rest, 4) as u64,
            word(rest, 8) as u64,
            word(rest, 12) as u64,
        ];
        let len = u16::from_le_bytes([rest[16], rest[17]]) as usize;
        let max = u16::from_le_bytes([rest[18], rest[19]]) as usize;
        if len > max || len % 2 != 0 || len == 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let buffer = usize::from_le_bytes(rest[24..32].try_into().unwrap());
        let name = buffer
            .checked_sub(data.as_ptr() as usize)
            .and_then(|off| data.get(off..)?.get(..len))
            .ok_or(err::ERROR_INVALID_DATA)?;
        let mut units = name
            .chunks_exact(2)
            .map(|u| u16::from_le_bytes([u[0], u[1]]))
            .collect::<Vec<_>>();
        if units.contains(&0) {
            return Err(err::ERROR_INVALID_DATA);
        }
        units.push(0);
        if !visit(info, &units) || next == 0 {
            break;
        }
        rest = &rest[next..];
    }
    Ok(())
}

unsafe fn enum_pagefiles(callback: LPCVOID, context: LPVOID, wide: bool) -> BOOL {
    if !threadpool::valid_callback(callback as usize) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut stale = false;
    let result = system(18, 1024).and_then(|data| {
        visit_pagefiles(&data, |mut info, units| {
            if !threadpool::valid_callback(callback as usize) {
                stale = true;
                return false;
            }
            let ansi;
            let ptr = if wide {
                units.as_ptr() as u64
            } else {
                ansi = strings::encode_cp(0, &String::from_utf16_lossy(units));
                ansi.as_ptr() as u64
            };
            crate::call_guest8(
                callback as usize,
                context as u64,
                info.as_mut_ptr() as u64,
                ptr,
                0,
                0,
                0,
                0,
                0,
            ) as u32
                != 0
        })
    });
    if stale {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result.map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn K32EnumPageFilesA(callback: LPCVOID, context: LPVOID) -> BOOL {
    enum_pagefiles(callback, context, false)
}

pub unsafe extern "win64" fn K32EnumPageFilesW(callback: LPCVOID, context: LPVOID) -> BOOL {
    enum_pagefiles(callback, context, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FALSE;
    use std::ptr::{null, null_mut};

    #[test]
    fn performance_respects_x64_bounds_and_reports_guest_counts() {
        unsafe {
            let mut bytes = [0xedu8; 106];
            let info = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(K32GetPerformanceInfo(info, 103), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(bytes, [0xed; 106]);
            assert_eq!(K32GetPerformanceInfo(null_mut(), 104), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(K32GetPerformanceInfo(info, 104), TRUE);
            assert_eq!((bytes[0], bytes[105]), (0xed, 0xed));
            assert_eq!(word(&bytes, 1), 104);
            assert_eq!(word(&bytes, 81), 4096);
            assert!(word(&bytes, 93) > 0);
            assert!(word(&bytes, 97) > 0);
        }
        let mut processes = [0u8; 512];
        processes[..4].copy_from_slice(&256u32.to_le_bytes());
        processes[4] = 3;
        processes[260] = 4;
        processes[96] = 10;
        processes[352] = 20;
        let mut perf = [0; 312];
        perf[112] = 12;
        perf[116] = 5;
        let data = performance(&[0; 64], &perf, &processes).unwrap();
        assert_eq!(
            (word(&data, 88), word(&data, 92), word(&data, 96)),
            (30, 2, 7)
        );
        assert_eq!(
            (word(&data, 56), word(&data, 64), word(&data, 72)),
            (17, 12, 5)
        );
        assert!(performance(&[0; 64], &perf, &processes[..340]).is_err());
    }

    #[test]
    fn module_queries_use_guest_names_only_and_truncate_whole_elements() {
        unsafe {
            let mut size = 0;
            let mut slots = [0xaau8; 10];
            let bases = slots.as_mut_ptr().add(1).cast();
            assert_eq!(K32EnumDeviceDrivers(bases, 7, &mut size), TRUE);
            assert!(size >= 8);
            assert_eq!(slots, [0xaa; 10]);
            assert_eq!(K32EnumDeviceDrivers(bases, 8, &mut size), TRUE);
            assert_eq!((slots[0], slots[9]), (0xaa, 0xaa));
            assert_eq!(K32EnumDeviceDrivers(null_mut(), 8, null_mut()), FALSE);
            let mut output = [0xccu8; 64];
            let ptr = output.as_mut_ptr().add(1);
            assert_eq!(
                K32GetDeviceDriverFileNameW(usize::MAX as LPVOID, ptr.cast(), 4),
                0
            );
            assert_eq!(output, [0xcc; 64]);

            let mut data = [0u8; 304];
            data[0] = 1;
            data[24..32].copy_from_slice(&0x414000u64.to_le_bytes());
            data[48..55].copy_from_slice(b"\\k\\test");
            assert_eq!(driver_name(&data, 0x414000, ptr, 8, false, false), Ok(4));
            assert_eq!(&output[..7], b"\xcctest\0\xcc");
            assert_eq!(driver_name(&data, 0x414000, ptr, 2, true, true), Ok(2));
            assert_eq!(&output[..6], b"\xcc\\\0k\0\0");
            assert!(modules(&data[..303]).is_err());
        }
    }

    #[test]
    fn page_file_records_reject_out_of_bounds_names_and_stop_on_request() {
        let mut data = [0u8; 80];
        for offset in [0, 40] {
            data[offset + 4] = 8;
            data[offset + 8] = 4;
            data[offset + 12] = 6;
            data[offset + 16] = 2;
            data[offset + 18] = 2;
            let raw = (data.as_ptr() as usize + offset + 32).to_le_bytes();
            data[offset + 24..offset + 32].copy_from_slice(&raw);
            data[offset + 32] = b'X';
        }
        data[0] = 40;
        let mut calls = 0;
        assert_eq!(
            visit_pagefiles(&data, |info, name| {
                assert_eq!(info, [32, 8, 4, 6]);
                assert_eq!(name, [88, 0]);
                calls += 1;
                false
            }),
            Ok(())
        );
        assert_eq!(calls, 1);
        data[64..72].fill(0xff);
        assert_eq!(
            visit_pagefiles(&data, |_, _| true),
            Err(err::ERROR_INVALID_DATA)
        );
        assert_eq!(visit_pagefiles(&[], |_, _| panic!()), Ok(()));
        unsafe {
            assert_eq!(K32EnumPageFilesW(null(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(system(18, 1024).unwrap().is_empty());
        }
    }
}
