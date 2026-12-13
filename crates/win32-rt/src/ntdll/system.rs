//! System and thread queries for the PE32+ guest. Adapted from Wine
//! 12.0-rc2 dlls/ntdll/{process,rtl,exception}.c, unix/{env,system,virtual}.c,
//! server/mapping.c, dlls/ntdll/tests/{rtl,wow64}.c and include/{winnt,winternl}.h.
//! Copyright 1996-1998 Marcus Meissner, 1996-1999, 2002, 2018, 2020 Alexandre Julliard,
//! 1999 Alex Korobka, 2003 Thomas Mertes, 2003 Eric Pouech,
//! 2025 Zhiyi Zhang for CodeWeavers and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    NtQueryInformationProcess, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL,
    STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_HANDLE, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::kernel32::{memory, process, string, sysinfo, time};
use crate::types::{HANDLE, INVALID_HANDLE_VALUE, NTSTATUS};
use crate::{handles, teb};
use pe_image::consts::IMAGE_FILE_MACHINE_AMD64;
use std::ffi::c_void;
use std::ptr;

// Wine's get_performance_info uses physical + swap capacity and subtracts
// available bytes. Report guest pages. Keep the observed peak separately
// from the current sample and leave an unavailable swap contribution out.
pub(super) fn system_commit_pages(available: u64) -> (u32, u32, u32) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static PEAK: AtomicU32 = AtomicU32::new(0);
    let ram = crate::process::physical_memory();
    #[cfg(target_os = "macos")]
    let (swap, free_swap) = unsafe {
        let mut stats: libc::xsw_usage = std::mem::zeroed();
        let mut size = size_of::<libc::xsw_usage>();
        if libc::sysctlbyname(
            c"vm.swapusage".as_ptr(),
            (&mut stats as *mut libc::xsw_usage).cast(),
            &mut size,
            ptr::null_mut(),
            0,
        ) == 0
            && size == size_of::<libc::xsw_usage>()
        {
            (stats.xsu_total, stats.xsu_avail)
        } else {
            (0, 0)
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (swap, free_swap) = (0u64, 0u64);
    let pages = |value: u64| (value / 0x1000).min(u32::MAX as u64) as u32;
    let used = ram
        .saturating_sub(available)
        .saturating_add(swap.saturating_sub(free_swap));
    let committed = pages(used);
    let peak = PEAK.fetch_max(committed, Ordering::Relaxed).max(committed);
    (committed, pages(ram.saturating_add(swap)), peak)
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && memory::inaccessible(p as usize, size_of::<T>(), true).is_none()
}

unsafe fn optional_write<T>(p: *mut T, value: T) {
    if !p.is_null() {
        p.write_unaligned(value);
    }
}

unsafe fn output<T>(target: *mut T, value: T) -> NTSTATUS {
    if !writable(target) {
        return STATUS_ACCESS_VIOLATION;
    }
    target.write_unaligned(value);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryDefaultLocale(user: u8, locale: *mut u32) -> NTSTATUS {
    let value = if user != 0 {
        string::GetUserDefaultLCID()
    } else {
        string::GetSystemDefaultLCID()
    };
    output(locale, value)
}

pub unsafe extern "win64" fn NtQueryDefaultUILanguage(language: *mut u16) -> NTSTATUS {
    output(language, string::GetUserDefaultUILanguage())
}

pub unsafe extern "win64" fn NtQueryInstallUILanguage(language: *mut u16) -> NTSTATUS {
    output(language, string::GetSystemDefaultLCID() as u16)
}

pub unsafe extern "win64" fn NtFlushProcessWriteBuffers() -> NTSTATUS {
    if memory::flush_process_write_buffers() {
        STATUS_SUCCESS
    } else {
        STATUS_UNSUCCESSFUL
    }
}

/// Read and validate both address-sized in/out fields before a memory
/// operation, and write them through the mixed-page staging path afterward.
/// When a call may change current protections, also reject overlapping
/// outputs which would become read-only, no-access or guarded.
pub(super) unsafe fn transform_range(
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    new_protect: Option<u32>,
    operation: impl FnOnce(usize, usize) -> Result<(usize, usize), NTSTATUS>,
) -> NTSTATUS {
    if base_addr.is_null() || region_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    const WORD: usize = size_of::<usize>();
    let mut address = [0u8; WORD];
    let mut size = [0u8; WORD];
    if !memory::guest_io_accessible(base_addr as usize, WORD, false)
        || !memory::guest_io_accessible(region_size as usize, WORD, false)
        || memory::read_guest_io_bytes(base_addr.cast(), &mut address).is_err()
        || memory::read_guest_io_bytes(region_size.cast(), &mut size).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let req_addr = usize::from_ne_bytes(address);
    let req_size = usize::from_ne_bytes(size);
    for output in [base_addr as usize, region_size as usize] {
        let ok = match new_protect {
            Some(prot) if req_addr != 0 => {
                memory::protect_output_accessible(output, WORD, req_addr, req_size, prot)
            }
            _ => memory::guest_io_accessible(output, WORD, true),
        };
        if !ok {
            return STATUS_ACCESS_VIOLATION;
        }
    }
    let (out_base, out_size) = match operation(req_addr, req_size) {
        Ok(result) => result,
        Err(status) => return status,
    };
    if memory::write_guest_io_bytes(base_addr.cast(), &out_base.to_ne_bytes()).is_err()
        || memory::write_guest_io_bytes(region_size.cast(), &out_size.to_ne_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

unsafe fn change_lock(
    process: HANDLE,
    address: *mut *mut c_void,
    size: *mut usize,
    flags: u32,
    lock: bool,
) -> NTSTATUS {
    if let Err(error) = memory::check_vm_process_handle(process) {
        return super::vm_err_to_ntstatus(error);
    }
    transform_range(address, size, None, |start, bytes| {
        memory::nt_lock_virtual_memory(start, bytes, flags, lock)
    })
}

/// Lock committed pages from the current guest's private allocations.
/// System-wide, unregistered and foreign mappings are not eligible.
pub unsafe extern "win64" fn NtLockVirtualMemory(
    process: HANDLE,
    address: *mut *mut c_void,
    size: *mut usize,
    flags: u32,
) -> NTSTATUS {
    change_lock(process, address, size, flags, true)
}

pub unsafe extern "win64" fn NtUnlockVirtualMemory(
    process: HANDLE,
    address: *mut *mut c_void,
    size: *mut usize,
    flags: u32,
) -> NTSTATUS {
    change_lock(process, address, size, flags, false)
}

const STATUS_NOT_SAME_DEVICE: NTSTATUS = 0xc000_00d4u32 as i32;

type ViewPair = [Option<(usize, u32)>; 2];

fn compare_views(
    snapshot: impl Fn() -> ViewPair,
    identity: impl Fn(usize, u32) -> Option<(u64, u64)>,
) -> NTSTATUS {
    let views = snapshot();
    let [Some((first, kind1)), Some((second, kind2))] = views else {
        return super::STATUS_INVALID_ADDRESS;
    };
    if kind1 == memory::MEM_PRIVATE || kind2 == memory::MEM_PRIVATE {
        return super::STATUS_CONFLICTING_ADDRESSES;
    }
    if first == second {
        return STATUS_SUCCESS;
    }

    // Wine server/mapping.c is_same_mapping requires SEC_IMAGE on the first
    // view only. Distinct ordinary views fail even for the same backing file.
    if kind1 != memory::MEM_IMAGE {
        return STATUS_NOT_SAME_DEVICE;
    }
    let a = identity(first, kind1);
    let b = identity(second, kind2);
    // The loader and file registry have their own locks. Take no VM lock
    // through either lookup, and reject a view removed during the query.
    if snapshot() != views {
        return super::STATUS_INVALID_ADDRESS;
    }
    match (a, b) {
        (Some(left), Some(right)) if left == right => STATUS_SUCCESS,
        _ => STATUS_NOT_SAME_DEVICE,
    }
}

/// Compare only identities recorded when these guest mappings were opened.
/// Querying never touches a guest page or reopens a name in the filesystem.
pub unsafe extern "win64" fn NtAreMappedFilesTheSame(
    first: *const c_void,
    second: *const c_void,
) -> NTSTATUS {
    compare_views(
        || memory::registered_view_pair(first as usize, second as usize),
        |base, kind| match kind {
            memory::MEM_IMAGE => crate::try_loader()?.mapped_image_identity(base),
            memory::MEM_MAPPED => crate::kernel32::file::mapped_file_identity_at(base),
            _ => None,
        },
    )
}

pub unsafe extern "win64" fn NtGetWriteWatch(
    process: HANDLE,
    flags: u32,
    base: *mut c_void,
    size: usize,
    addresses: *mut *mut c_void,
    count: *mut usize,
    granularity: *mut u32,
) -> NTSTATUS {
    if let Err(error) = memory::check_vm_process_handle(process) {
        return super::vm_err_to_ntstatus(error);
    }
    memory::nt_get_write_watch(flags, base, size, addresses, count, granularity)
}

pub unsafe extern "win64" fn NtResetWriteWatch(
    process: HANDLE,
    base: *mut c_void,
    size: usize,
) -> NTSTATUS {
    if let Err(error) = memory::check_vm_process_handle(process) {
        return super::vm_err_to_ntstatus(error);
    }
    memory::nt_reset_write_watch(base, size)
}

pub unsafe extern "win64" fn NtFlushVirtualMemory(
    process: HANDLE,
    address: *mut *const c_void,
    size: *mut usize,
    iosb: *mut u8,
) -> NTSTATUS {
    if let Err(error) = memory::check_vm_process_handle(process) {
        return super::vm_err_to_ntstatus(error);
    }
    // Wine 12.0-rc2 unix/virtual.c leaves this optional block untouched.
    // Our mapping backend has no byte-completion report. Do not pretend
    // to provide one when a caller asks for an IO_STATUS_BLOCK.
    if !iosb.is_null() {
        return STATUS_NOT_SUPPORTED;
    }
    memory::nt_flush_virtual_memory(address, size)
}

// STATUS_INVALID_PARAMETER_n follows the spelling of the failing argument.
const INVALID_CLASS: NTSTATUS = 0xc000_00f0u32 as i32;
const INVALID_COUNT: NTSTATUS = 0xc000_00f1u32 as i32;
const INVALID_INFO: NTSTATUS = 0xc000_00f3u32 as i32;
const INVALID_SIZE: NTSTATUS = 0xc000_00f4u32 as i32;

pub unsafe extern "win64" fn NtSetInformationVirtualMemory(
    process: HANDLE,
    class: u32,
    count: usize,
    entries: *const c_void,
    info: *const c_void,
    size: u32,
) -> NTSTATUS {
    match class {
        0 => {
            // VmPrefetchInformation
            if info.is_null() {
                return INVALID_INFO;
            }
            if size != size_of::<u32>() as u32 {
                return INVALID_SIZE;
            }
            if count == 0 {
                return INVALID_COUNT;
            }
            if memory::inaccessible(info as usize, size_of::<u32>(), false).is_some() {
                return STATUS_ACCESS_VIOLATION;
            }
            memory::prefetch_virtual_memory(
                process,
                count,
                entries,
                info.cast::<u32>().read_unaligned(),
            )
        }
        // VmPageDirtyStateInformation requires write exceptions.
        3 => STATUS_NOT_SUPPORTED,
        _ => INVALID_CLASS,
    }
}

pub unsafe extern "win64" fn RtlSetUnhandledExceptionFilter(handler: *mut c_void) {
    process::SetUnhandledExceptionFilter(handler);
}

// The Win64 TEB exposes CurrentTransactionHandle at 0x17b8. The NT runtime
// only associates the opaque handle with this thread (phnt ntrtl.h).
// Nothing here opens, closes or commits a transaction.
const CURRENT_TRANSACTION: usize = 0x17b8;

pub unsafe extern "win64" fn RtlGetCurrentTransaction() -> HANDLE {
    teb::field(teb::current(), CURRENT_TRANSACTION)
}

pub unsafe extern "win64" fn RtlSetCurrentTransaction(handle: HANDLE) -> u32 {
    if handle == INVALID_HANDLE_VALUE {
        return 0;
    }
    teb::set_field(teb::current(), CURRENT_TRANSACTION, handle);
    1 // LOGICAL
}

pub unsafe extern "win64" fn RtlConvertDeviceFamilyInfoToString(
    family_size: *mut u32,
    form_size: *mut u32,
    family: *mut u16,
    form: *mut u16,
) -> u32 {
    // The sizes are byte counts including NUL. The guest is the desktop
    // Windows SKU, without a host hardware form factor exposed.
    const FAMILY: &str = "Windows.Desktop";
    const FORM: &str = "Unknown";
    const FAMILY_BYTES: usize = (FAMILY.len() + 1) * 2;
    const FORM_BYTES: usize = (FORM.len() + 1) * 2;
    if !writable(family_size) || !writable(form_size) {
        return STATUS_INVALID_PARAMETER as u32;
    }
    if family_size.read_unaligned() < FAMILY_BYTES as u32
        || form_size.read_unaligned() < FORM_BYTES as u32
    {
        family_size.write_unaligned(FAMILY_BYTES as u32);
        form_size.write_unaligned(FORM_BYTES as u32);
        return STATUS_BUFFER_TOO_SMALL as u32;
    }
    if family.is_null() || form.is_null() {
        return STATUS_INVALID_PARAMETER as u32;
    }
    if memory::inaccessible(family as usize, FAMILY_BYTES, true).is_some()
        || memory::inaccessible(form as usize, FORM_BYTES, true).is_some()
    {
        return STATUS_ACCESS_VIOLATION as u32;
    }
    for (dst, text) in [(family, FAMILY), (form, FORM)] {
        for (i, ch) in text.encode_utf16().chain([0]).enumerate() {
            dst.add(i).write_unaligned(ch);
        }
    }
    STATUS_SUCCESS as u32
}

// SYSTEM_SUPPORTED_PROCESSOR_ARCHITECTURES_INFORMATION. The loader accepts
// AMD64 PE32+ images. It has no native WoW64 or ARM64EC guest container.
// Both the current process and ChildProcessObj represent that same guest ABI.
const KERNEL: u32 = 1 << 16;
const USER: u32 = 1 << 17;
const NATIVE: u32 = 1 << 18;
const PROCESS: u32 = 1 << 19;

fn architectures(handle: HANDLE) -> Result<[u32; 2], NTSTATUS> {
    if !handle.is_null()
        && !process::is_self(handle)
        && handles::get_as::<process::ChildProcessObj>(handle).is_none()
    {
        return Err(STATUS_INVALID_HANDLE);
    }
    let flags = KERNEL | USER | NATIVE | if handle.is_null() { 0 } else { PROCESS };
    Ok([IMAGE_FILE_MACHINE_AMD64 as u32 | flags, 0])
}

pub unsafe extern "win64" fn RtlWow64GetCurrentMachine() -> u16 {
    IMAGE_FILE_MACHINE_AMD64
}

pub unsafe extern "win64" fn RtlWow64GetProcessMachines(
    process: HANDLE,
    current: *mut u16,
    native: *mut u16,
) -> NTSTATUS {
    let machines = match architectures(process) {
        Ok(list) => list,
        Err(status) => return status,
    };
    if (!current.is_null() && !writable(current)) || (!native.is_null() && !writable(native)) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut guest = 0;
    let mut system = 0;
    for entry in machines {
        if entry & NATIVE != 0 {
            system = entry as u16;
        } else if entry & PROCESS != 0 {
            guest = entry as u16;
        }
    }
    optional_write(current, guest);
    optional_write(native, system);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlWow64IsWowGuestMachineSupported(
    machine: u16,
    supported: *mut u8,
) -> NTSTATUS {
    let machines = match architectures(ptr::null_mut()) {
        Ok(list) => list,
        Err(status) => return status,
    };
    let is_guest = machines
        .into_iter()
        .any(|entry| entry & (NATIVE | USER) == USER && entry as u16 == machine);
    output(supported, is_guest as u8)
}

pub unsafe extern "win64" fn RtlWow64GetSharedInfoProcess(
    process: HANDLE,
    is_wow64: *mut u8,
    _info: *mut c_void,
) -> NTSTATUS {
    let mut peb32 = 0usize;
    let status = NtQueryInformationProcess(
        process,
        26,
        ptr::addr_of_mut!(peb32).cast(),
        size_of::<usize>() as u32,
        ptr::null_mut(),
    );
    if status != STATUS_SUCCESS {
        return status;
    }
    // Native processes have no WOW64INFO. Leave the optional record untouched.
    if peb32 != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    output(is_wow64, 0)
}

unsafe fn query_value<T: Copy>(query: *const u8, query_len: u32) -> Result<T, NTSTATUS> {
    if query.is_null() || (query_len as usize) < size_of::<T>() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if memory::inaccessible(query as usize, size_of::<T>(), false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(query.cast::<T>().read_unaligned())
}

pub unsafe extern "win64" fn NtQuerySystemInformationEx(
    class: u32,
    query: *const u8,
    query_len: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    if !ret.is_null() && !writable(ret) {
        return STATUS_ACCESS_VIOLATION;
    }
    let fits =
        |size: usize| !out.is_null() && memory::inaccessible(out as usize, size, true).is_none();
    match class {
        83 => {
            // SystemProcessorIdleCycleTimeInformation takes a single group id.
            match query_value::<u16>(query, query_len) {
                Ok(0) => (),
                Ok(_) => return STATUS_INVALID_PARAMETER,
                Err(status) => return status,
            }
            let count = crate::process::num_cpus();
            let needed = count * size_of::<u64>() as u32;
            optional_write(ret, needed);
            if len < needed {
                return STATUS_BUFFER_TOO_SMALL;
            }
            if !fits(needed as usize) {
                return STATUS_ACCESS_VIOLATION;
            }
            let Some(cycles) = time::idle_processor_cycles().filter(|v| v.len() == count as usize)
            else {
                return STATUS_UNSUCCESSFUL;
            };
            ptr::copy_nonoverlapping(cycles.as_ptr().cast::<u8>(), out, needed as usize);
            STATUS_SUCCESS
        }
        107 => {
            // SystemLogicalProcessorInformationEx. Only complete records
            // are written on short-buffer returns. No Win32 LastError updates.
            let relation = match query_value::<u32>(query, query_len) {
                Ok(value) => value,
                Err(status) => {
                    optional_write(ret, 0);
                    return status;
                }
            };
            if !matches!(relation, 0..=4 | 0xffff) {
                optional_write(ret, 0);
                // The older guest topology has no die/module records.
                return if matches!(relation, 5..=7) {
                    STATUS_UNSUCCESSFUL
                } else {
                    STATUS_INVALID_PARAMETER
                };
            }
            let records = sysinfo::build_lpi_ex(relation);
            optional_write(ret, records.len() as u32);
            let mut bytes = 0;
            while bytes + 8 <= records.len() {
                let size =
                    u32::from_le_bytes(records[bytes + 4..bytes + 8].try_into().unwrap()) as usize;
                if size < 8 || size > records.len() - bytes {
                    return STATUS_UNSUCCESSFUL;
                }
                if bytes + size > len as usize {
                    break;
                }
                bytes += size;
            }
            if bytes > 0 {
                if !fits(bytes) {
                    return STATUS_ACCESS_VIOLATION;
                }
                ptr::copy_nonoverlapping(records.as_ptr(), out, bytes);
            }
            if bytes < records.len() {
                STATUS_INFO_LENGTH_MISMATCH
            } else {
                STATUS_SUCCESS
            }
        }
        175 => {
            // SystemCpuSetInformation uses guest topology and supports
            // process-independent or current-process queries only.
            let handle = match query_value::<HANDLE>(query, query_len) {
                Ok(value) => value,
                Err(status) => return status,
            };
            if !handle.is_null() && !process::is_self(handle) {
                return if handles::get_as::<process::ChildProcessObj>(handle).is_some() {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_INVALID_HANDLE
                };
            }
            let needed = crate::process::num_cpus() * 32;
            if len < needed {
                optional_write(ret, needed);
                return STATUS_BUFFER_TOO_SMALL;
            }
            if !fits(needed as usize) {
                return STATUS_ACCESS_VIOLATION;
            }
            let mut written = 0;
            let saved = teb::last_error();
            let ok = sysinfo::GetSystemCpuSetInformation(out, len, &mut written, handle, 0);
            teb::set_last_error(saved);
            if ok != 0 && written == needed {
                optional_write(ret, written);
                STATUS_SUCCESS
            } else {
                STATUS_UNSUCCESSFUL
            }
        }
        181 | 230 => {
            // SystemSupportedProcessorArchitectures and ...Architectures2.
            let handle = match query_value::<HANDLE>(query, query_len) {
                Ok(value) => value,
                Err(status) => return status,
            };
            let list = match architectures(handle) {
                Ok(entries) => entries,
                Err(status) => return status,
            };
            let needed = size_of_val(&list) as u32;
            optional_write(ret, needed);
            if len < needed {
                return STATUS_BUFFER_TOO_SMALL;
            }
            output(out.cast(), list)
        }
        _ => {
            optional_write(ret, 0);
            STATUS_INVALID_INFO_CLASS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use std::ptr::{null, null_mut};

    #[test]
    fn nt_system_queries_expose_commit_pages_and_local_handle_counts() {
        use super::super::NtQuerySystemInformation;
        let mut bytes = [0xccu8; 314];
        let mut size = 0u32;
        unsafe {
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(
                NtQuerySystemInformation(2, out, 311, &mut size),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(size, 312);
            assert_eq!(bytes, [0xcc; 314]);
            assert_eq!(
                NtQuerySystemInformation(2, out, 312, &mut size),
                STATUS_SUCCESS
            );
            let [used, limit, peak] = out.add(48).cast::<[u32; 3]>().read_unaligned();
            assert!(limit > 0 && used <= limit && used <= peak);
            assert_eq!((bytes[0], bytes[313]), (0xcc, 0xcc));
            assert_eq!(
                NtQuerySystemInformation(5, out, 312, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(
                out.add(96).cast::<u32>().read_unaligned(),
                handles::live_count()
            );
            assert_eq!(
                out.add(200).cast::<u64>().read_unaligned(),
                memory::committed_private_bytes()
            );
            let before = bytes;
            assert_eq!(
                NtQuerySystemInformation(18, out, 312, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(size, 0);
            assert_eq!(bytes, before);
            assert_eq!(
                NtQuerySystemInformation(21, out, 63, &mut size),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(size, 64);
            assert_eq!(bytes, before);
            assert_eq!(NtQuerySystemInformation(21, out, 64, &mut size), STATUS_SUCCESS);
            let (low, high, flags) = memory::guest_file_cache_limits();
            assert_eq!(out.add(24).cast::<usize>().read_unaligned(), low / 4096);
            assert_eq!(out.add(32).cast::<usize>().read_unaligned(), high / 4096);
            assert_eq!(out.add(60).cast::<u32>().read_unaligned(), flags);
            assert_eq!(&bytes[65..], &before[65..]);
        }
    }

    #[test]
    fn system_entries_resolve_with_native_widths() {
        type P = *mut c_void;
        type R = *const c_void;
        macro_rules! check {
            ($name:ident, ($($ty:ty),*) -> $result:ty) => {{
                let _: unsafe extern "win64" fn($($ty),*) -> $result = $name;
                let name = stringify!($name);
                let symbol = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(crate::lookup("ntdll.dll", name), Some(symbol.ptr.0));
            }};
        }
        check!(NtAreMappedFilesTheSame, (R, R) -> NTSTATUS);
        check!(NtQueryDefaultLocale, (u8, *mut u32) -> NTSTATUS);
        check!(NtQueryDefaultUILanguage, (*mut u16) -> NTSTATUS);
        check!(NtQueryInstallUILanguage, (*mut u16) -> NTSTATUS);
        check!(NtFlushProcessWriteBuffers, () -> NTSTATUS);
        check!(NtFlushVirtualMemory, (HANDLE, *mut R, *mut usize, *mut u8) -> NTSTATUS);
        check!(NtGetWriteWatch, (HANDLE, u32, P, usize, *mut P, *mut usize, *mut u32) -> NTSTATUS);
        check!(NtResetWriteWatch, (HANDLE, P, usize) -> NTSTATUS);
        check!(NtSetInformationVirtualMemory, (HANDLE, u32, usize, R, R, u32) -> NTSTATUS);
        check!(RtlSetUnhandledExceptionFilter, (P) -> ());
        check!(RtlGetCurrentTransaction, () -> HANDLE);
        check!(RtlSetCurrentTransaction, (HANDLE) -> u32);
        check!(RtlConvertDeviceFamilyInfoToString,
               (*mut u32, *mut u32, *mut u16, *mut u16) -> u32);
        check!(RtlWow64GetCurrentMachine, () -> u16);
        check!(RtlWow64GetProcessMachines, (HANDLE, *mut u16, *mut u16) -> NTSTATUS);
        check!(RtlWow64IsWowGuestMachineSupported, (u16, *mut u8) -> NTSTATUS);
        check!(RtlWow64GetSharedInfoProcess, (HANDLE, *mut u8, P) -> NTSTATUS);
        check!(NtQuerySystemInformationEx,
               (u32, *const u8, u32, *mut u8, u32, *mut u32) -> NTSTATUS);
    }

    #[test]
    fn locks_reject_foreign_or_invalid_ranges_before_touching_a_host_page() {
        unsafe {
            let mut raw = [0x35u8; 18];
            let slot = raw.as_mut_ptr().add(1);
            let address = slot.cast::<*mut c_void>();
            let size = slot.add(8).cast::<usize>();
            address.write_unaligned(1usize as _);
            size.write_unaligned(1);
            let saved = raw;
            for f in [NtLockVirtualMemory, NtUnlockVirtualMemory] {
                assert_eq!(f(null_mut(), address, size, 1), STATUS_INVALID_HANDLE);
                assert_eq!(
                    f(CURRENT_PROCESS, address, size, 2),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(
                    f(CURRENT_PROCESS, 1usize as _, size, 1),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(
                    f(CURRENT_PROCESS, address, 1usize as _, 1),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(raw, saved);
            }
        }
    }

    #[test]
    fn allocate_ex_honors_requirements_and_guards_overlapping_inout() {
        use super::super::NtAllocateVirtualMemoryEx;
        use memory::{
            MemAddressRequirements, MemExtendedParameter, VirtualFree, MEM_COMMIT, MEM_RELEASE,
            MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE,
        };
        unsafe {
            let mut raw = [0x5au8; 60];
            let start = raw.as_mut_ptr().add(1);
            let address = start.cast::<*mut c_void>();
            let size = start.add(8).cast::<usize>();
            let param = start.add(16).cast::<MemExtendedParameter>();
            let req = start.add(32).cast::<MemAddressRequirements>();
            address.write_unaligned(null_mut());
            size.write_unaligned(0x1001);
            param.write_unaligned(MemExtendedParameter {
                ty_flags: 1,
                value: req as u64,
            });
            req.write_unaligned(MemAddressRequirements {
                alignment: 0x20000,
                ..Default::default()
            });
            let allocate = |addr, n, desc| {
                NtAllocateVirtualMemoryEx(
                    CURRENT_PROCESS,
                    addr,
                    n,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                    desc,
                    1,
                )
            };
            assert_eq!(
                allocate(1usize as _, size, param.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                allocate(address, 1usize as _, param.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                allocate(address, size, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                allocate(address, size, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert!(address.read_unaligned().is_null());
            assert_eq!(size.read_unaligned(), 0x1001);
            assert_eq!(allocate(address, size, param.cast()), STATUS_SUCCESS);
            let base = address.read_unaligned();
            assert!(!base.is_null());
            assert_eq!((base as usize) & 0x1ffff, 0);
            assert_eq!(size.read_unaligned(), 0x2000);
            assert_eq!(raw[0], 0x5a);
            assert_eq!(raw[57..], [0x5a; 3]);
            let target = base.cast::<u8>().add(1).cast::<*mut c_void>();
            target.write_unaligned(base);
            assert_eq!(
                NtAllocateVirtualMemoryEx(
                    CURRENT_PROCESS,
                    target,
                    size,
                    MEM_COMMIT,
                    PAGE_READONLY,
                    null_mut(),
                    0,
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(target.read_unaligned(), base);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn mapped_identity_is_asymmetric_and_requires_both_descriptors() {
        use memory::{MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE};
        let image = Some((0x10000, MEM_IMAGE));
        let file = Some((0x20000, MEM_MAPPED));
        let private = Some((0x30000, MEM_PRIVATE));
        let other_image = Some((0x40000, MEM_IMAGE));
        let other_file = Some((0x50000, MEM_MAPPED));
        for (views, result) in [
            ([image, file], STATUS_SUCCESS),
            ([image, other_image], STATUS_SUCCESS),
            ([file, file], STATUS_SUCCESS),
            ([file, image], STATUS_NOT_SAME_DEVICE),
            ([file, other_file], STATUS_NOT_SAME_DEVICE),
            (
                [private, private],
                super::super::STATUS_CONFLICTING_ADDRESSES,
            ),
            ([image, private], super::super::STATUS_CONFLICTING_ADDRESSES),
            ([None, private], super::super::STATUS_INVALID_ADDRESS),
        ] {
            assert_eq!(compare_views(|| views, |_, _| Some((7, 10))), result);
        }
        for rhs in [None, Some((8, 10)), Some((7, 11))] {
            assert_eq!(
                compare_views(
                    || [image, file],
                    |_, kind| {
                        if kind == MEM_IMAGE {
                            Some((7, 10))
                        } else {
                            rhs
                        }
                    }
                ),
                STATUS_NOT_SAME_DEVICE
            );
        }
        assert_eq!(
            compare_views(|| [image, file], |_, _| None),
            STATUS_NOT_SAME_DEVICE
        );
        let removed = std::cell::Cell::new(false);
        assert_eq!(
            compare_views(
                || if removed.replace(true) {
                    [image, None]
                } else {
                    [image, file]
                },
                |_, _| Some((7, 10)),
            ),
            super::super::STATUS_INVALID_ADDRESS
        );
        assert_eq!(
            unsafe { NtAreMappedFilesTheSame(null(), null()) },
            super::super::STATUS_INVALID_ADDRESS
        );
    }

    #[test]
    fn locale_queries_write_only_lcid_or_langid() {
        unsafe {
            let mut buf = [0x55u8; 6];
            let p = buf.as_mut_ptr().add(1);
            for (user, expected) in [
                (0, string::GetSystemDefaultLCID()),
                (1, string::GetUserDefaultLCID()),
            ] {
                assert_eq!(NtQueryDefaultLocale(user, p.cast()), 0);
                assert_eq!(p.cast::<u32>().read_unaligned(), expected);
                assert_eq!([buf[0], buf[5]], [0x55; 2]);
            }
            buf.fill(0x55);
            assert_eq!(NtQueryDefaultUILanguage(p.cast()), 0);
            assert_eq!(
                p.cast::<u16>().read_unaligned(),
                string::GetUserDefaultUILanguage()
            );
            assert_eq!(NtQueryInstallUILanguage(p.cast()), 0);
            assert_eq!(
                p.cast::<u16>().read_unaligned(),
                string::GetSystemDefaultLCID() as u16
            );
            assert_eq!(&buf[3..], &[0x55; 3]);
            assert_eq!(
                NtQueryInstallUILanguage(null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryDefaultLocale(0, 1usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn transaction_is_the_current_teb_slot() {
        unsafe {
            let saved = RtlGetCurrentTransaction();
            let value = 0x1234_5678_9abc_def0usize as HANDLE;
            assert_eq!(RtlSetCurrentTransaction(value), 1);
            assert_eq!(teb::field::<HANDLE>(teb::current(), 0x17b8), value);
            assert_eq!(RtlGetCurrentTransaction(), value);
            assert_eq!(RtlSetCurrentTransaction(INVALID_HANDLE_VALUE), 0);
            assert_eq!(RtlGetCurrentTransaction(), value);
            assert_eq!(RtlSetCurrentTransaction(null_mut()), 1);
            assert!(RtlGetCurrentTransaction().is_null());
            teb::set_field(teb::current(), CURRENT_TRANSACTION, saved);
        }
    }

    #[test]
    fn family_and_form_use_byte_counts_and_write_only_when_both_fit() {
        unsafe {
            let mut storage = [0x55u8; 59];
            let p = storage.as_mut_ptr().add(1);
            let (a, b) = (p.cast::<u32>(), p.add(4).cast::<u32>());
            let (family, form) = (p.add(8).cast::<u16>(), p.add(40).cast::<u16>());
            a.write_unaligned(32);
            b.write_unaligned(15);
            assert_eq!(
                RtlConvertDeviceFamilyInfoToString(a, b, family, form),
                STATUS_BUFFER_TOO_SMALL as u32
            );
            assert_eq!((a.read_unaligned(), b.read_unaligned()), (32, 16));
            assert_eq!(&storage[9..], &[0x55; 50]);
            assert_eq!(
                RtlConvertDeviceFamilyInfoToString(a, b, null_mut(), form),
                STATUS_INVALID_PARAMETER as u32
            );
            assert_eq!(RtlConvertDeviceFamilyInfoToString(a, b, family, form), 0);
            for (dest, text) in [(family, "Windows.Desktop"), (form, "Unknown")] {
                for (i, ch) in text.encode_utf16().chain([0]).enumerate() {
                    assert_eq!(dest.add(i).read_unaligned(), ch);
                }
            }
            assert_eq!(storage[0], 0x55);
            assert_eq!(&storage[57..], &[0x55; 2]);
        }
    }

    #[test]
    fn native_architecture_and_optional_wow64_outputs_agree() {
        unsafe {
            let mut bytes = [0x5au8; 11];
            let out = bytes.as_mut_ptr().add(1);
            let (guest, native) = (out.cast::<u16>(), out.add(2).cast::<u16>());
            assert_eq!(RtlWow64GetCurrentMachine(), 0x8664);
            assert_eq!(
                RtlWow64GetProcessMachines(CURRENT_PROCESS, guest, native),
                0
            );
            assert_eq!(
                (guest.read_unaligned(), native.read_unaligned()),
                (0, 0x8664)
            );
            assert_eq!(
                RtlWow64GetProcessMachines(CURRENT_PROCESS, null_mut(), null_mut()),
                0
            );
            assert_eq!(
                RtlWow64GetProcessMachines(0x7777usize as HANDLE, guest, native),
                STATUS_INVALID_HANDLE
            );
            let mut wow64_info = [0xa5u8; 64];
            assert_eq!(
                RtlWow64GetSharedInfoProcess(CURRENT_PROCESS, out, wow64_info.as_mut_ptr().cast()),
                0
            );
            assert_eq!(out.read(), 0);
            assert_eq!(wow64_info, [0xa5; 64]);
            for machine in [0x14cu16, 0x8664, 0xaa64] {
                out.write(1);
                assert_eq!(RtlWow64IsWowGuestMachineSupported(machine, out), 0);
                assert_eq!(out.read(), 0);
            }

            for class in [181, 230] {
                for (handle, flags) in [(null_mut(), 0x70000u32), (CURRENT_PROCESS, 0xf0000)] {
                    let mut q = [0u8; 9];
                    q.as_mut_ptr()
                        .add(1)
                        .cast::<HANDLE>()
                        .write_unaligned(handle);
                    let input = q.as_ptr().add(1);
                    let mut size = 0;
                    bytes.fill(0x5a);
                    assert_eq!(
                        NtQuerySystemInformationEx(class, input, 7, out, 8, &mut size),
                        STATUS_INVALID_PARAMETER
                    );
                    assert_eq!(
                        NtQuerySystemInformationEx(class, input, 8, out, 7, &mut size),
                        STATUS_BUFFER_TOO_SMALL
                    );
                    assert_eq!(size, 8);
                    assert_eq!(bytes, [0x5a; 11]);
                    assert_eq!(
                        NtQuerySystemInformationEx(class, input, 8, out, 10, &mut size),
                        0
                    );
                    assert_eq!(out.cast::<[u32; 2]>().read_unaligned(), [flags | 0x8664, 0]);
                    assert_eq!([bytes[0], bytes[9], bytes[10]], [0x5a; 3]);
                }
            }
        }
    }

    #[test]
    fn cpu_queries_reject_unknown_group_and_return_whole_records() {
        unsafe {
            let mut needed = u32::MAX;
            let q = 1u16.to_le_bytes();
            assert_eq!(
                NtQuerySystemInformationEx(83, q.as_ptr(), 2, null_mut(), 0, &mut needed),
                STATUS_INVALID_PARAMETER
            );
            let q = 0u16.to_le_bytes();
            assert_eq!(
                NtQuerySystemInformationEx(83, q.as_ptr(), 2, null_mut(), 0, &mut needed),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(needed, crate::process::num_cpus() * 8);
            let relation = 0xffffu32.to_le_bytes();
            let call = |out, len, ret| {
                NtQuerySystemInformationEx(107, relation.as_ptr(), 4, out, len, ret)
            };
            assert_eq!(
                call(null_mut(), 0, &mut needed),
                STATUS_INFO_LENGTH_MISMATCH
            );
            let mut bytes = vec![0x55u8; needed as usize + 2];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(call(out, needed, &mut needed), 0);
            let first = out.add(4).cast::<u32>().read_unaligned();
            assert!((8..needed).contains(&first));
            let expected = bytes[1..=first as usize].to_vec();
            bytes.fill(0x55);
            assert_eq!(
                call(out, first - 1, &mut needed),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert!(bytes.iter().all(|&x| x == 0x55));
            assert_eq!(
                call(out, first + 1, &mut needed),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(&bytes[1..=first as usize], &expected);
            assert!(bytes[first as usize + 1..].iter().all(|&x| x == 0x55));

            let q = 0usize.to_le_bytes();
            let err = teb::last_error();
            let mut actual = 43;
            assert_eq!(
                NtQuerySystemInformationEx(175, q.as_ptr(), 8, null_mut(), u32::MAX, &mut actual),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(actual, 43);
            assert_eq!(
                NtQuerySystemInformationEx(175, q.as_ptr(), 8, null_mut(), 0, &mut needed),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(needed, crate::process::num_cpus() * 32);
            let mut cpu_sets = vec![0xccu8; needed as usize + 2];
            assert_eq!(
                NtQuerySystemInformationEx(
                    175,
                    q.as_ptr(),
                    8,
                    cpu_sets.as_mut_ptr().add(1),
                    needed,
                    &mut actual
                ),
                0
            );
            assert_eq!(actual, needed);
            assert_eq!(cpu_sets[0], 0xcc);
            assert_eq!(cpu_sets[needed as usize + 1], 0xcc);
            assert_eq!(teb::last_error(), err);
        }
    }

    #[test]
    fn write_watch_sees_guest_writes_and_rejects_foreign_handles() {
        use memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEM_WRITE_WATCH, PAGE_READWRITE};
        unsafe {
            let current = CURRENT_PROCESS;
            let length = 0x10000usize;
            let base = memory::VirtualAlloc(
                null_mut(),
                length,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let mut raw = [0x55u8; 22];
            let address = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let count = raw.as_mut_ptr().add(9).cast::<usize>();
            let granularity = raw.as_mut_ptr().add(17).cast::<u32>();
            let read =
                |h, flags| NtGetWriteWatch(h, flags, base, length, address, count, granularity);
            let saved = teb::last_error();
            count.write_unaligned(1);
            assert_eq!(read(null_mut(), 0), STATUS_INVALID_HANDLE);
            assert_eq!(read(current, 2), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtResetWriteWatch(null_mut(), base, length),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(read(current, 0), STATUS_SUCCESS);
            assert_eq!(count.read_unaligned(), 0);
            let unit = granularity.read_unaligned();
            assert!(unit.is_power_of_two() && unit >= 4096 && unit as usize <= length);

            memory::write_guest_io_bytes(base.cast(), &[0x5e]).unwrap();
            count.write_unaligned(1);
            assert_eq!(read(current, 1), STATUS_SUCCESS);
            assert_eq!(address.read_unaligned(), base);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(read(current, 0), STATUS_SUCCESS);
            assert_eq!(count.read_unaligned(), 0);
            memory::write_guest_io_bytes(base.cast(), &[0x75]).unwrap();
            assert_eq!(NtResetWriteWatch(current, base, length), STATUS_SUCCESS);
            count.write_unaligned(1);
            assert_eq!(read(current, 0), STATUS_SUCCESS);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!([raw[0], raw[21]], [0x55; 2]);
            assert_eq!(teb::last_error(), saved);

            let mut addr = base.cast_const();
            let mut size = length;
            let mut iosb = [0x55u8; 16];
            assert_eq!(
                NtFlushVirtualMemory(null_mut(), &mut addr, &mut size, null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtFlushVirtualMemory(current, &mut addr, &mut size, iosb.as_mut_ptr()),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(iosb, [0x55; 16]);
            assert_eq!(
                NtFlushVirtualMemory(current, &mut addr, &mut size, null_mut()),
                0xc000_0088u32 as i32
            );
            assert_ne!(memory::VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn prefetch_argument_order_and_range_validation() {
        unsafe {
            let mut flags = [0u8; 5];
            let info = flags.as_mut_ptr().add(1).cast::<c_void>();
            let mut range = [0u8; 17];
            let entries = range.as_mut_ptr().add(1).cast::<c_void>();
            let call = |class, count, entries, info, size| {
                NtSetInformationVirtualMemory(CURRENT_PROCESS, class, count, entries, info, size)
            };
            assert_eq!(call(2, 0, null(), null(), 0), INVALID_CLASS);
            assert_eq!(call(3, 0, null(), null(), 0), STATUS_NOT_SUPPORTED);
            assert_eq!(call(0, 0, null(), null(), 0), INVALID_INFO);
            assert_eq!(call(0, 0, null(), info, 3), INVALID_SIZE);
            assert_eq!(call(0, 0, null(), info, 4), INVALID_COUNT);
            assert_eq!(
                call(0, 1, null(), 1usize as *const c_void, 4),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(call(0, 1, null(), info, 4), STATUS_ACCESS_VIOLATION);
            info.cast::<u32>().write_unaligned(1);
            assert_eq!(call(0, 1, entries, info, 4), INVALID_INFO);
            info.cast::<u32>().write_unaligned(0);
            assert_eq!(call(0, 1, entries, info, 4), 0xc000_00f2u32 as i32);
            // A readable stack view is valid advisory input.
            entries
                .cast::<[usize; 2]>()
                .write_unaligned([flags.as_ptr() as usize, flags.len()]);
            assert_eq!(call(0, 1, entries, info, 4), STATUS_SUCCESS);
        }
    }
}
