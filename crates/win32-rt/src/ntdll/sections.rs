//! Process-local data sections adapted from Wine 12.0-rc2
//! dlls/ntdll/unix/{sync,virtual}.c, server/mapping.c, include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 1997, 1999, 2002, 2020 Alexandre
//! Julliard, 1999-2000 Juergen Schmied, 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The same per-handle grant and mapping registry back the Win32 and NT
//! calls. Only ordinary data mappings are supported here. No remote
//! mapping, image, placeholder or deferred commitment is simulated.

use super::{
    sync_objects::section_attributes, system::transform_range, vm_err_to_ntstatus, OBJ_INHERIT,
    OBJ_OPENIF, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_CONFLICTING_ADDRESSES,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PAGE_PROTECTION, STATUS_INVALID_PARAMETER,
    STATUS_NOT_MAPPED_VIEW, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::kernel32::{file, memory};
use crate::types::{err, HANDLE, NTSTATUS};
use crate::{handles, teb};
use std::ffi::c_void;
use std::ptr::null_mut;

const SEC_COMMIT: u32 = 0x0800_0000;
const SEC_RESERVE: u32 = 0x0400_0000;
const STATUS_INVALID_VIEW_SIZE: NTSTATUS = 0xc000_001fu32 as i32;
const STATUS_MAPPED_ALIGNMENT: NTSTATUS = 0xc000_0220u32 as i32;
const STATUS_MAPPED_FILE_SIZE_ZERO: NTSTATUS = 0xc000_011eu32 as i32;

fn check_creation_parameters(parameters: *const c_void, count: u32) -> Result<(), NTSTATUS> {
    if count == 0 {
        Ok(())
    } else if parameters.is_null() || count > 6 {
        Err(STATUS_INVALID_PARAMETER)
    } else {
        Err(STATUS_NOT_SUPPORTED)
    }
}

fn check_data_protection(protect: u32) -> Result<(), NTSTATUS> {
    match protect {
        memory::PAGE_READONLY | memory::PAGE_READWRITE | memory::PAGE_WRITECOPY => Ok(()),
        memory::PAGE_EXECUTE_READ
        | memory::PAGE_EXECUTE_READWRITE
        | memory::PAGE_EXECUTE_WRITECOPY => Err(STATUS_NOT_SUPPORTED),
        _ => Err(STATUS_INVALID_PAGE_PROTECTION),
    }
}

unsafe fn optional_size(field: *const i64) -> Result<u64, NTSTATUS> {
    if field.is_null() {
        return Ok(0);
    }
    let mut bytes = [0; 8];
    if !memory::guest_io_accessible(field as usize, 8, false)
        || memory::read_guest_io_bytes(field.cast(), &mut bytes).is_err()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    i64::from_le_bytes(bytes)
        .try_into()
        .map_err(|_| STATUS_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn NtCreateSectionEx(
    out: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    maximum_size: *const i64,
    protect: u32,
    flags: u32,
    file_handle: HANDLE,
    parameters: *const c_void,
    count: u32,
) -> NTSTATUS {
    if !memory::guest_io_accessible(out as usize, 8, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(status) =
        check_creation_parameters(parameters, count).and_then(|_| check_data_protection(protect))
    {
        return status;
    }
    match flags {
        SEC_COMMIT => {}
        SEC_RESERVE if !file_handle.is_null() => {}
        0 => return STATUS_INVALID_PARAMETER,
        _ => return STATUS_NOT_SUPPORTED,
    }
    let size = match optional_size(maximum_size) {
        Ok(size) => size,
        Err(status) => return status,
    };
    if file_handle.is_null() && size == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if !file_handle.is_null() {
        let Some(file) = file::get_file(file_handle) else {
            return STATUS_INVALID_HANDLE;
        };
        if file.kind != file::FileKind::Disk || file.win_path.is_empty() {
            return STATUS_NOT_SUPPORTED;
        }
        // Only map existing guest data. Do not grow or truncate a backing
        // file as a side effect of creating a section.
        let Ok(meta) = file.file().metadata() else {
            return super::STATUS_UNSUCCESSFUL;
        };
        if size > meta.len() {
            return STATUS_NOT_SUPPORTED;
        }
        if meta.len() == 0 {
            return STATUS_MAPPED_FILE_SIZE_ZERO;
        }
    }
    let (attrs, name) = match section_attributes(attributes) {
        Ok(pair) => pair,
        Err(status) => return status,
    };
    let handle_flags = if attrs & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let saved = teb::last_error();
    let h = file::create_mapping_with_access(
        file_handle,
        protect | flags,
        size,
        name,
        access,
        handle_flags,
    );
    let error = teb::last_error();
    teb::set_last_error(saved);
    if h.is_null() {
        return match error {
            err::ERROR_INVALID_HANDLE => STATUS_OBJECT_TYPE_MISMATCH,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
            err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
            1006 => STATUS_MAPPED_FILE_SIZE_ZERO,
            _ => STATUS_INVALID_PARAMETER,
        };
    }
    let status = if error == err::ERROR_ALREADY_EXISTS {
        if attrs & OBJ_OPENIF == 0 {
            handles::close(h);
            return STATUS_OBJECT_NAME_COLLISION;
        }
        STATUS_OBJECT_NAME_EXISTS
    } else {
        STATUS_SUCCESS
    };
    if memory::write_guest_io_bytes(out.cast(), &(h as usize).to_ne_bytes()).is_err() {
        handles::close(h);
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

pub unsafe extern "win64" fn NtMapViewOfSectionEx(
    section: HANDLE,
    process: HANDLE,
    address: *mut *mut c_void,
    section_offset: *const i64,
    view_size: *mut usize,
    allocation_type: u32,
    protect: u32,
    parameters: *const c_void,
    count: u32,
) -> NTSTATUS {
    if let Err(error) = memory::check_vm_process_handle(process) {
        return vm_err_to_ntstatus(error);
    }
    if let Err(status) = check_data_protection(protect) {
        return status;
    }
    let offset = match optional_size(section_offset) {
        Ok(offset) => offset,
        Err(status) => return status,
    };
    let mut mapped = null_mut();
    let saved = teb::last_error();
    let result = transform_range(address, view_size, None, |base, size| {
        if base & 0xffff != 0 || offset & 0xffff != 0 {
            return Err(STATUS_MAPPED_ALIGNMENT);
        }
        let (total, _, _) = file::mapping_info(section).ok_or_else(|| {
            if handles::get(section).is_some() {
                STATUS_OBJECT_TYPE_MISMATCH
            } else {
                STATUS_INVALID_HANDLE
            }
        })?;
        if offset >= total || size as u64 > total - offset {
            return Err(STATUS_INVALID_VIEW_SIZE);
        }
        let bytes = if size == 0 {
            (total - offset) as usize
        } else {
            size
        };
        let rounded = bytes
            .checked_next_multiple_of(4096)
            .ok_or(STATUS_INVALID_VIEW_SIZE)?;
        let view = file::MapViewOfFile3(
            section,
            process,
            base as *mut c_void,
            offset,
            bytes,
            allocation_type,
            protect,
            parameters.cast_mut(),
            count,
        );
        if view.is_null() {
            return Err(match teb::last_error() {
                err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
                err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
                err::ERROR_NOACCESS => STATUS_ACCESS_VIOLATION,
                1132 => STATUS_MAPPED_ALIGNMENT,
                err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
                err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
                err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
                _ => STATUS_CONFLICTING_ADDRESSES,
            });
        }
        mapped = view;
        Ok((view as usize, rounded))
    });
    if result != STATUS_SUCCESS && !mapped.is_null() {
        file::UnmapViewOfFile(mapped);
    }
    teb::set_last_error(saved);
    result
}

pub unsafe extern "win64" fn NtUnmapViewOfSectionEx(
    process: HANDLE,
    address: *const c_void,
    flags: u32,
) -> NTSTATUS {
    const TRANSIENT_BOOST: u32 = 1;
    if flags & !(TRANSIENT_BOOST | memory::MEM_PRESERVE_PLACEHOLDER) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if flags & memory::MEM_PRESERVE_PLACEHOLDER != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if let Err(error) = memory::check_vm_process_handle(process) {
        return vm_err_to_ntstatus(error);
    }
    // An NT unmap accepts any address inside the view. Do not unregister
    // loader images, private VM or unrelated host maps.
    let [Some((base, memory::MEM_MAPPED)), _] = memory::registered_view_pair(address as usize, 0)
    else {
        return STATUS_NOT_MAPPED_VIEW;
    };
    let saved = teb::last_error();
    let ok = file::UnmapViewOfFileEx(base as *const c_void, flags);
    teb::set_last_error(saved);
    if ok != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_NOT_MAPPED_VIEW
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::ntdll::{nt_query_section, NtClose};
    use memory::{PAGE_READONLY, PAGE_READWRITE};
    use std::ptr::null;

    const ALL: u32 = 0xf001f;

    #[test]
    fn data_sections_preserve_grants_offsets_and_view_sizes() {
        unsafe {
            let mut record = [0xabu8; 34];
            let start = record.as_mut_ptr().add(1);
            let h = start.cast::<HANDLE>();
            let size = start.add(8).cast::<i64>();
            let address = start.add(16).cast::<*mut c_void>();
            let len = start.add(24).cast::<usize>();
            size.write_unaligned(0x10001);
            let saved = teb::last_error();
            let create = |access, count| {
                NtCreateSectionEx(
                    h,
                    access,
                    null(),
                    size,
                    PAGE_READWRITE,
                    SEC_COMMIT,
                    null_mut(),
                    null(),
                    count,
                )
            };
            assert_eq!(create(ALL, 1), STATUS_INVALID_PARAMETER);
            assert_eq!(h.read_unaligned() as usize, 0xabab_abab_abab_abab);
            let map = |section, offset, protect| {
                NtMapViewOfSectionEx(
                    section,
                    CURRENT_PROCESS,
                    address,
                    offset,
                    len,
                    0,
                    protect,
                    null(),
                    0,
                )
            };
            assert_eq!(create(4, 0), 0);
            let read_only = h.read_unaligned();
            let mut info = [0xacu8; 24];
            assert_eq!(
                nt_query_section(read_only, 0, info.as_mut_ptr(), 24, null_mut()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(info, [0xac; 24]);
            address.write_unaligned(null_mut());
            len.write_unaligned(0);
            assert_eq!(map(read_only, null(), PAGE_READWRITE), STATUS_ACCESS_DENIED);
            assert_eq!(map(read_only, null(), PAGE_READONLY), 0);
            let ro = address.read_unaligned();
            assert_eq!(len.read_unaligned(), 0x11000);
            assert_eq!(NtUnmapViewOfSectionEx(CURRENT_PROCESS, ro, 0), 0);
            assert_eq!(NtClose(read_only), 0);

            assert_eq!(create(ALL, 0), 0);
            let section = h.read_unaligned();
            assert_eq!(
                nt_query_section(section, 0, info.as_mut_ptr(), 24, null_mut()),
                0
            );
            assert_eq!(u64::from_le_bytes(info[16..].try_into().unwrap()), 0x11000);
            address.write_unaligned(null_mut());
            len.write_unaligned(0);
            assert_eq!(map(section, &1, PAGE_READWRITE), STATUS_MAPPED_ALIGNMENT);
            assert_eq!(
                map(section, &0x20000, PAGE_READWRITE),
                STATUS_INVALID_VIEW_SIZE
            );
            assert_eq!(
                map(section, 1usize as _, PAGE_READWRITE),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(map(section, null(), PAGE_READWRITE), 0);
            let first = address.read_unaligned().cast::<u8>();
            assert_eq!(len.read_unaligned(), 0x11000);
            assert_eq!((first as usize) & 0xffff, 0);
            first.add(0x10005).write(0x54);
            address.write_unaligned(null_mut());
            len.write_unaligned(0x1001);
            assert_eq!(
                map(section, &0x10000, PAGE_READONLY),
                STATUS_INVALID_VIEW_SIZE
            );
            len.write_unaligned(6);
            assert_eq!(map(section, &0x10000, PAGE_READONLY), 0);
            let second = address.read_unaligned().cast::<u8>();
            assert_eq!(len.read_unaligned(), 0x1000);
            assert_eq!(second.add(5).read(), 0x54);
            assert_eq!(NtClose(section), 0);
            assert_eq!(
                NtUnmapViewOfSectionEx(CURRENT_PROCESS, first.cast(), 0x10),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUnmapViewOfSectionEx(CURRENT_PROCESS, first.add(1).cast(), 1),
                0
            );
            assert_eq!(
                NtUnmapViewOfSectionEx(CURRENT_PROCESS, first.cast(), 0),
                STATUS_NOT_MAPPED_VIEW
            );
            assert_eq!(NtUnmapViewOfSectionEx(CURRENT_PROCESS, second.cast(), 0), 0);
            assert_eq!(teb::last_error(), saved);
            assert_eq!([record[0], record[33]], [0xab; 2]);
        }
    }

    // Wine 12.0-rc2 dlls/kernel32/tests/virtual.c:875-920. The guest
    // section extent rounds up independently of the logical payload size.
    #[test]
    fn ordinary_and_extended_views_share_a_rounded_anonymous_section() {
        unsafe {
            let mut section = null_mut();
            assert_eq!(
                NtCreateSectionEx(
                    &mut section,
                    ALL,
                    null(),
                    &4090,
                    PAGE_READWRITE,
                    SEC_COMMIT,
                    null_mut(),
                    null(),
                    0
                ),
                0
            );
            assert_eq!(file::mapping_size(section), Some(4090));
            let mut info = [0u8; 24];
            assert_eq!(
                nt_query_section(section, 0, info.as_mut_ptr(), 24, null_mut()),
                0
            );
            assert_eq!(u64::from_le_bytes(info[16..].try_into().unwrap()), 4096);
            assert_eq!(
                u32::from_le_bytes(info[8..12].try_into().unwrap()),
                SEC_COMMIT
            );
            let mut ordinary = null_mut();
            let mut len = 4096;
            assert_eq!(
                crate::ntdll::NtMapViewOfSection(
                    section,
                    CURRENT_PROCESS,
                    &mut ordinary,
                    0,
                    0,
                    null_mut(),
                    &mut len,
                    2,
                    0,
                    PAGE_READWRITE
                ),
                0
            );
            assert_eq!(len, 4096);
            ordinary.cast::<u8>().add(4095).write(0x29);
            let mut extended = null_mut();
            assert_eq!(
                NtMapViewOfSectionEx(
                    section,
                    CURRENT_PROCESS,
                    &mut extended,
                    null(),
                    &mut len,
                    0,
                    PAGE_READONLY,
                    null(),
                    0
                ),
                0
            );
            assert_eq!(len, 4096);
            assert_eq!(extended.cast::<u8>().add(4095).read(), 0x29);
            assert_eq!(NtClose(section), 0);
            assert_eq!(NtUnmapViewOfSectionEx(CURRENT_PROCESS, extended, 0), 0);
            assert_eq!(NtUnmapViewOfSectionEx(CURRENT_PROCESS, ordinary, 0), 0);
        }
    }
}
