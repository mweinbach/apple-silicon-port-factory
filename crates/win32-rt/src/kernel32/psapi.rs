//! Process status queries for the current guest and its tracked children.
//!
//! Based on Wine 12.0-rc2 dlls/kernelbase/debug.c (copyright 1999 Alexandre
//! Julliard), dlls/psapi/tests/psapi_main.c (copyright 2005 Felix Nawothnig,
//! 2012 Dmitry Timoshkov) and dlls/kernel32/tests/process.c (copyright 2002
//! Eric Pouech, 2006 Dmitry Timoshkov, 2014 Michael Müller).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{memory, process};
use crate::types::{err, BOOL, FALSE, HANDLE, LPSTR, LPWSTR, NTSTATUS, TRUE};
use crate::{handles, ntdll, strings, teb};
use std::ffi::c_void;

mod system;
// @exports K32EnumDeviceDrivers K32EnumPageFilesA K32EnumPageFilesW K32GetDeviceDriverBaseNameA
// @exports K32GetDeviceDriverBaseNameW K32GetDeviceDriverFileNameA K32GetDeviceDriverFileNameW
// @exports K32GetPerformanceInfo
pub use system::{
    K32EnumDeviceDrivers, K32EnumPageFilesA, K32EnumPageFilesW, K32GetDeviceDriverBaseNameA,
    K32GetDeviceDriverBaseNameW, K32GetDeviceDriverFileNameA, K32GetDeviceDriverFileNameW,
    K32GetPerformanceInfo,
};

mod watch;
pub(super) use watch::{get_limits, set_limits};
// @exports K32EmptyWorkingSet K32GetWsChanges K32GetWsChangesEx K32InitializeProcessForWsWatch
pub use watch::{
    K32EmptyWorkingSet, K32GetWsChanges, K32GetWsChangesEx, K32InitializeProcessForWsWatch,
};

const PROCESS_NAME_NATIVE: u32 = 1;

fn fail(error: u32) -> BOOL {
    teb::set_last_error(error);
    FALSE
}

/// Like EnumProcesses, report only the bytes *written*. A short array is
/// valid and the caller can retry if it received a full buffer.
pub unsafe extern "win64" fn K32EnumProcesses(ids: *mut u32, bytes: u32, used: *mut u32) -> BOOL {
    if !memory::guest_io_accessible(used as usize, 4, true) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut count = 0u32;
    if bytes >= 4 {
        let processes = process::guest_process_ids();
        let n = processes.len().min((bytes / 4) as usize);
        let bytes = std::slice::from_raw_parts(processes.as_ptr().cast::<u8>(), n * 4);
        if !memory::guest_io_accessible(ids as usize, n * 4, true)
            || memory::write_guest_io_bytes(ids.cast(), bytes).is_err()
        {
            return fail(err::ERROR_NOACCESS);
        }
        count = bytes.len() as u32;
    }
    if memory::write_guest_io_bytes(used.cast(), &count.to_le_bytes()).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

pub(super) fn process_image(handle: HANDLE, flags: u32) -> Result<String, u32> {
    if flags & !PROCESS_NAME_NATIVE != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let path = if process::is_self(handle) {
        crate::process::try_config()
            .map(|c| c.exe_path.clone())
            .or_else(|| crate::try_loader().and_then(|l| l.module_path(None)))
            .ok_or(err::ERROR_MOD_NOT_FOUND)?
    } else {
        handles::get_as::<process::ChildProcessObj>(handle)
            .ok_or(err::ERROR_INVALID_HANDLE)?
            .exe_win
            .clone()
    };
    if flags & PROCESS_NAME_NATIVE != 0 {
        Ok(crate::path::win32_to_nt_device_path(&path))
    } else {
        Ok(path)
    }
}

// The accepted capacity includes the NUL. The returned length excludes it.
// Neither the length nor the buffer is changed on failure. ANSI uses bytes
// in the same UTF-8 code page as the rest of the guest file APIs.
unsafe fn write_image<T: Copy + Default>(text: &[T], out: *mut T, size: *mut u32) -> BOOL {
    let mut raw = [0u8; 4];
    if !memory::guest_io_accessible(size as usize, 4, false)
        || memory::read_guest_io_bytes(size.cast(), &mut raw).is_err()
    {
        return fail(err::ERROR_NOACCESS);
    }
    if (u32::from_le_bytes(raw) as usize) <= text.len() {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = (text.len() + 1) * std::mem::size_of::<T>();
    if !memory::guest_io_accessible(size as usize, 4, true)
        || !memory::guest_io_accessible(out as usize, bytes, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    // T is a byte or a WCHAR. Stage the terminator with the name so a
    // denied suffix never leaves the caller with an unterminated prefix.
    let mut terminated = text.to_vec();
    terminated.push(T::default());
    let raw = std::slice::from_raw_parts(terminated.as_ptr().cast::<u8>(), bytes);
    if memory::write_guest_io_bytes(out.cast(), raw).is_err()
        || memory::write_guest_io_bytes(size.cast(), &(text.len() as u32).to_le_bytes()).is_err()
    {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

pub(super) unsafe fn query_process_image_w(
    handle: HANDLE,
    flags: u32,
    out: LPWSTR,
    size: *mut u32,
) -> BOOL {
    if size.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match process_image(handle, flags) {
        Ok(path) => write_image(&strings::to_wide(&path), out, size),
        Err(status) => fail(status),
    }
}

pub(super) unsafe fn query_process_image_a(
    handle: HANDLE,
    flags: u32,
    out: LPSTR,
    size: *mut u32,
) -> BOOL {
    if size.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match process_image(handle, flags) {
        Ok(path) => write_image(path.as_bytes(), out, size),
        Err(status) => fail(status),
    }
}

pub(super) unsafe fn process_image_name_w(handle: HANDLE, out: LPWSTR, mut size: u32) -> u32 {
    if query_process_image_w(handle, PROCESS_NAME_NATIVE, out, &mut size) == FALSE {
        return 0;
    }
    size
}

pub unsafe extern "win64" fn K32GetProcessImageFileNameA(
    handle: HANDLE,
    out: LPSTR,
    mut size: u32,
) -> u32 {
    if query_process_image_a(handle, PROCESS_NAME_NATIVE, out, &mut size) == FALSE {
        return 0;
    }
    size
}

// PSAPI_WORKING_SET_BLOCK uses a five-bit protection index, unlike the
// Win32Protection field of PSAPI_WORKING_SET_EX_BLOCK. See the psapi.h
// definitions and https://learn.microsoft.com/windows/win32/api/psapi/ns-psapi-psapi_working_set_block
fn working_set_block(page: usize, attributes: usize) -> Option<usize> {
    use memory::{
        PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
        PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
    };
    const PAGE_NOCACHE: u32 = 0x200;
    if attributes & 1 == 0 {
        return None;
    }
    let prot = ((attributes >> 4) & 0x7ff) as u32;
    let index = match prot & 0xff {
        PAGE_READONLY => 1,
        PAGE_EXECUTE => 2,
        PAGE_EXECUTE_READ => 3,
        PAGE_READWRITE => 4,
        PAGE_WRITECOPY => 5,
        PAGE_EXECUTE_READWRITE => 6,
        PAGE_EXECUTE_WRITECOPY => 7,
        _ => return None,
    };
    let noncache = usize::from(prot & PAGE_NOCACHE != 0) << 3;
    let guard = usize::from(prot & PAGE_GUARD != 0) << 4;
    let count = ((attributes >> 1) & 7) << 5;
    let shared = ((attributes >> 15) & 1) << 8;
    Some((page & !0xfff) | shared | count | guard | noncache | index)
}

// Enumerate only registered guest mappings. VM does not include arbitrary
// host process mappings or their addresses in its working-set walk.
pub(crate) unsafe fn query_working_set(
    process: HANDLE,
    info: *mut c_void,
    len: usize,
    ret_len: *mut usize,
) -> NTSTATUS {
    if !process::is_self(process) {
        return if handles::get_as::<process::ChildProcessObj>(process).is_some() {
            log::warn!("QueryWorkingSet cannot inspect another guest's residency");
            ntdll::STATUS_NOT_SUPPORTED
        } else {
            ntdll::STATUS_INVALID_HANDLE
        };
    }
    const WORD: usize = std::mem::size_of::<usize>();
    if (!ret_len.is_null() && !memory::guest_io_accessible(ret_len as usize, WORD, true))
        || (len >= WORD && !memory::guest_io_accessible(info as usize, WORD, true))
    {
        return ntdll::STATUS_ACCESS_VIOLATION;
    }
    let capacity = (len / WORD).saturating_sub(1);
    let mut blocks = Vec::new();
    let mut count = 0usize;
    let mut allocation_failed = false;
    // No guest access while the VM registry is locked. Keep at most the
    // supplied capacity, but continue counting all pages on a short buffer.
    if let Err(status) = memory::visit_working_set(|page, attributes| {
        let Some(block) = working_set_block(page, attributes) else {
            return;
        };
        if count < capacity && !allocation_failed {
            if blocks.try_reserve(1).is_err() {
                allocation_failed = true;
            } else {
                blocks.push(block);
            }
        }
        count += 1;
    }) {
        return status;
    }
    // At most one entry per 4 KiB guest page, so this fits in SIZE_T.
    let required = (count + 1) * WORD;
    if required <= len {
        if allocation_failed {
            return ntdll::STATUS_NO_MEMORY;
        }
        let entries = std::slice::from_raw_parts(blocks.as_ptr().cast::<u8>(), required - WORD);
        if !memory::guest_io_accessible(info as usize, required, true)
            || memory::write_guest_io_bytes(info.cast::<u8>().wrapping_add(WORD), entries).is_err()
        {
            return ntdll::STATUS_ACCESS_VIOLATION;
        }
    }
    if (len >= WORD && memory::write_guest_io_bytes(info.cast(), &count.to_le_bytes()).is_err())
        || (!ret_len.is_null()
            && memory::write_guest_io_bytes(ret_len.cast(), &required.to_le_bytes()).is_err())
    {
        return ntdll::STATUS_ACCESS_VIOLATION;
    }
    if required > len {
        ntdll::STATUS_INFO_LENGTH_MISMATCH
    } else {
        ntdll::STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn K32QueryWorkingSet(
    process: HANDLE,
    info: *mut c_void,
    bytes: u32,
) -> BOOL {
    let status = ntdll::NtQueryVirtualMemory(
        process,
        std::ptr::null(),
        1,
        info,
        bytes as usize,
        std::ptr::null_mut(),
    );
    if status != ntdll::STATUS_SUCCESS {
        return fail(ntdll::RtlNtStatusToDosError(status));
    }
    TRUE
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, get_working_set_ex.
// Copyright 1997, 2002, 2020 Alexandre Julliard. LGPL-2.1-or-later.
pub(crate) unsafe fn query_working_set_ex(
    process: HANDLE,
    info: *mut c_void,
    len: usize,
    ret_len: *mut usize,
) -> NTSTATUS {
    if process != handles::CURRENT_PROCESS {
        return ntdll::STATUS_INVALID_INFO_CLASS;
    }
    // Win64 MEMORY_WORKING_SET_EX_INFORMATION is a pointer followed by
    // ULONG_PTR flags. A partial trailing record is ignored, including its
    // address, but the success byte count retains the caller's length.
    const RECORD: usize = 16;
    if len < RECORD {
        return ntdll::STATUS_INFO_LENGTH_MISMATCH;
    }
    let used = len - len % RECORD;
    if used > isize::MAX as usize
        || !memory::guest_io_accessible(info as usize, used, false)
        || !memory::guest_io_accessible(info as usize, used, true)
        || (!ret_len.is_null() && !memory::guest_io_accessible(ret_len as usize, 8, true))
    {
        return ntdll::STATUS_ACCESS_VIOLATION;
    }
    for offset in (0..used).step_by(RECORD) {
        let item = info.cast::<u8>().wrapping_add(offset);
        let mut address = [0u8; 8];
        if memory::read_guest_io_bytes(item, &mut address).is_err() {
            return ntdll::STATUS_ACCESS_VIOLATION;
        }
        let attr = memory::working_set_attributes(usize::from_le_bytes(address));
        if memory::write_guest_io_bytes(item.wrapping_add(8), &attr.to_le_bytes()).is_err() {
            return ntdll::STATUS_ACCESS_VIOLATION;
        }
    }
    if !ret_len.is_null()
        && memory::write_guest_io_bytes(ret_len.cast(), &len.to_le_bytes()).is_err()
    {
        return ntdll::STATUS_ACCESS_VIOLATION;
    }
    ntdll::STATUS_SUCCESS
}

pub unsafe extern "win64" fn K32QueryWorkingSetEx(
    process: HANDLE,
    info: *mut c_void,
    bytes: u32,
) -> BOOL {
    let status = ntdll::NtQueryVirtualMemory(
        process,
        std::ptr::null(),
        4,
        info,
        bytes as usize,
        std::ptr::null_mut(),
    );
    if status != ntdll::STATUS_SUCCESS {
        return fail(ntdll::RtlNtStatusToDosError(status));
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn guest_process_ids_are_returned_as_complete_dwords() {
        unsafe {
            let mut buffer = [0xccu8; 16];
            let ids = buffer.as_mut_ptr().add(1).cast::<u32>();
            let used = buffer.as_mut_ptr().add(11).cast::<u32>();
            assert_eq!(K32EnumProcesses(null_mut(), 0, used), TRUE);
            assert_eq!(used.read_unaligned(), 0);
            assert_eq!(K32EnumProcesses(ids, 3, used), TRUE);
            assert_eq!(used.read_unaligned(), 0);
            assert_eq!(ids.read_unaligned(), 0xcccc_cccc);
            assert_eq!(K32EnumProcesses(ids, 7, used), TRUE);
            assert_eq!(used.read_unaligned(), 4);
            assert_eq!(ids.read_unaligned(), process::GetCurrentProcessId());
            assert_eq!((buffer[0], buffer[5], buffer[15]), (0xcc, 0xcc, 0xcc));
            assert_eq!(K32EnumProcesses(ids, 8, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(K32EnumProcesses(null_mut(), 4, used), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            let before = buffer;
            assert_eq!(K32EnumProcesses(usize::MAX as *mut u32, 4, used), FALSE);
            assert_eq!(K32EnumProcesses(ids, 8, usize::MAX as *mut u32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(buffer, before);
        }
    }

    #[test]
    fn process_and_page_outputs_cross_host_protection_boundaries_safely() {
        use memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        unsafe {
            let base = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            std::ptr::write_bytes(base, 0xcc, 4096);
            let ids = base.add(1).cast::<u32>();
            let used = base.add(13).cast::<u32>();
            let name = base.add(25).cast::<u16>();
            let size = base.add(49).cast::<u32>();
            let record = base.add(65);
            let ret = base.add(85).cast::<usize>();
            let resident = base.add(0x4000);
            resident.write_volatile(0x55);
            record.cast::<usize>().write_unaligned(resident as usize);
            size.write_unaligned(12);
            let guard = base.add(4096);
            let mut old = 0;
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
                TRUE
            );
            assert_eq!(K32EnumProcesses(ids, 4, used), TRUE);
            assert_eq!(
                write_image(&strings::to_wide("image.exe"), name, size),
                TRUE
            );
            assert_eq!(
                query_working_set_ex(handles::CURRENT_PROCESS, record.cast(), 17, ret),
                ntdll::STATUS_SUCCESS
            );
            assert_eq!(
                query_working_set_ex(handles::CURRENT_PROCESS, guard.sub(8).cast(), 16, ret),
                ntdll::STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
                TRUE
            );
            assert_eq!(old, PAGE_NOACCESS);
            assert_eq!(ids.read_unaligned(), process::GetCurrentProcessId());
            assert_eq!(used.read_unaligned(), 4);
            assert_eq!(strings::read_wide_z(name, 12), "image.exe");
            assert_eq!(size.read_unaligned(), 9);
            assert_eq!(record.cast::<usize>().read_unaligned(), resident as usize);
            assert_ne!(record.add(8).cast::<usize>().read_unaligned() & 1, 0);
            assert_eq!(ret.read_unaligned(), 17);
            for offset in [0, 5, 12, 17, 24, 45, 48, 53, 64, 81, 84, 93, 4095] {
                assert_eq!(base.add(offset).read(), 0xcc);
            }
            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn resident_page_list_reports_required_count_without_a_partial_array() {
        use handles::CURRENT_PROCESS;
        use memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        let address = 0x1_2345_6000;
        assert_eq!(working_set_block(address, 0x8000), None);
        assert_eq!(
            working_set_block(address, 0x8003 | (0x220 << 4)),
            Some(address | 0x12b)
        );
        assert_eq!(
            working_set_block(address, 1 | (0x80 << 4)),
            Some(address | 7)
        );
        unsafe {
            let page = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            page.cast::<u8>().write_volatile(0x5a);
            let mut short = [0xacu8; 26];
            let count = short.as_mut_ptr().add(1).cast::<usize>();
            let needed = short.as_mut_ptr().add(17).cast::<usize>();
            assert_eq!(
                query_working_set(CURRENT_PROCESS, count.cast(), 8, needed),
                ntdll::STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(needed.read_unaligned(), (count.read_unaligned() + 1) * 8);
            assert!(count.read_unaligned() >= 1);
            assert_eq!(K32QueryWorkingSet(CURRENT_PROCESS, count.cast(), 15), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(&short[9..17], &[0xac; 8]);
            let length = needed.read_unaligned() + 1024;
            let mut output = vec![0xabu8; length + 2];
            let data = output.as_mut_ptr().add(1).cast::<usize>();
            let ok = K32QueryWorkingSet(CURRENT_PROCESS, data.cast(), length as u32);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            assert_eq!(ok, TRUE);
            let num = data.read_unaligned();
            assert!(num < length / 8);
            assert!((1..=num).any(|i| data.add(i).read_unaligned() == (page as usize | 4)));
            assert_eq!((output[0], output[length + 1]), (0xab, 0xab));
            assert_eq!(
                K32QueryWorkingSet(handles::CURRENT_THREAD, count.cast(), 8),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn working_set_consumes_complete_records_without_faulting_in_targets() {
        use handles::CURRENT_PROCESS;
        use memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        unsafe {
            let mut bytes = [0xabu8; 64];
            let info = bytes.as_mut_ptr().add(1).cast::<usize>();
            let ret = bytes.as_mut_ptr().add(49).cast::<usize>();
            info.write_unaligned(0);
            assert_eq!(
                query_working_set_ex(CURRENT_PROCESS, info.cast(), 15, ret),
                ntdll::STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(ret.read_unaligned(), 0xabab_abab_abab_abab);
            assert_eq!(K32QueryWorkingSetEx(CURRENT_PROCESS, info.cast(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(K32QueryWorkingSetEx(CURRENT_PROCESS, null_mut(), 16), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                query_working_set_ex(handles::CURRENT_THREAD, info.cast(), 16, ret),
                ntdll::STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(
                query_working_set_ex(CURRENT_PROCESS, info.cast(), 24, ret),
                ntdll::STATUS_SUCCESS
            );
            assert_eq!(ret.read_unaligned(), 24);
            assert_eq!(info.add(1).read_unaligned(), 0);
            assert_eq!(info.add(2).read_unaligned(), 0xabab_abab_abab_abab);

            let page = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            let target = page.cast::<u8>().add(3);
            target.write_volatile(0x42);
            info.add(2).write_unaligned(target as usize);
            assert_eq!(K32QueryWorkingSetEx(CURRENT_PROCESS, info.cast(), 40), TRUE);
            let flags = info.add(3).read_unaligned();
            assert_eq!(info.add(2).read_unaligned(), target as usize);
            assert_eq!(info.add(4).read_unaligned(), 0xabab_abab_abab_abab);
            assert_eq!(target.read_volatile(), 0x42);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            assert_eq!(flags & 1, 1);
            assert_eq!((flags >> 4) & 0x7ff, PAGE_READWRITE as usize);
            assert_eq!(flags & 0x8000, 0);
            assert_eq!(K32QueryWorkingSetEx(CURRENT_PROCESS, info.cast(), 32), TRUE);
            assert_eq!(info.add(3).read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[57]), (0xab, 0xab));
        }
    }

    #[test]
    fn packed_image_queries_preserve_lengths_and_short_buffers() {
        unsafe {
            let path = crate::path::win32_to_nt_device_path("C:\\Bin\\短.exe");
            assert!(path.ends_with("\\Bin\\短.exe"));
            let units = strings::to_wide(&path);
            let mut buf = [0xabu8; 256];
            let size = buf.as_mut_ptr().add(1).cast::<u32>();
            let out = buf.as_mut_ptr().add(7);
            size.write_unaligned(units.len() as u32);
            assert_eq!(write_image(&units, out.cast(), size), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned() as usize, units.len());
            assert_eq!(out.read(), 0xab);
            size.write_unaligned(units.len() as u32 + 1);
            let before = buf;
            assert_eq!(write_image(&units, usize::MAX as *mut u16, size), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                write_image(&units, out.cast(), usize::MAX as *mut u32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(buf, before);
            assert_eq!(write_image(&units, out.cast(), size), TRUE);
            assert_eq!(strings::read_wide_z(out.cast(), units.len() + 1), path);
            assert_eq!(size.read_unaligned() as usize, units.len());
            size.write_unaligned(path.len() as u32 + 1);
            assert_eq!(write_image(path.as_bytes(), out, size), TRUE);
            assert_eq!(size.read_unaligned() as usize, path.len());
            assert_eq!(strings::read_ansi_z(out, path.len() + 1), path);
            assert_eq!(K32GetProcessImageFileNameA(null_mut(), out, 120), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                query_process_image_w(handles::CURRENT_PROCESS, 2, out.cast(), size),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(size.read_unaligned() as usize, path.len());
        }
    }
}
