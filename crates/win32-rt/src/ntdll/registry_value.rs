//! Guest value queries adapted from Wine 12.0-rc2
//! dlls/ntdll/{reg,unix/registry}.c, server/registry.c, tests/reg.c and
//! include/winternl.h. Copyright 1999 Juergen Schmied, 1999, 2000
//! Alexandre Julliard, 2005 Ivan Leo Puoti and Laurent Pinchart.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The multi-value operation uses the Windows Win64 contract (Microsoft
//! Learn NtQueryMultipleValueKey and PHNT ntregapi.h). The Wine stub
//! declares its fifth argument by value. On Windows it is a PULONG.

use super::registry::{
    counted, dwords, publish, read, registry_error, wide, writable, write,
    STATUS_INSUFFICIENT_RESOURCES,
};
use super::{
    STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER, STATUS_NO_MORE_ENTRIES, STATUS_SUCCESS,
    UNICODE_STRING,
};
use crate::advapi32;
use crate::types::{HANDLE, NTSTATUS};
use std::ffi::c_void;

const STATUS_DATATYPE_MISALIGNMENT: NTSTATUS = 0x8000_0002u32 as i32;

unsafe fn value_info(
    key: HANDLE,
    name: Option<&str>,
    index: u32,
    class: u32,
    out: *mut u8,
    len: u32,
    result: *mut u32,
) -> Result<NTSTATUS, NTSTATUS> {
    if class > 4 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // PHNT and WDK describe the full aligned form as a QWORD-aligned
    // record. The partial variant in Wine's tests/reg.c also accepts a
    // pointer at +4. Never dereference a guest record as a Rust struct.
    if class == 3 && out as usize & 7 != 0 {
        return Err(STATUS_DATATYPE_MISALIGNMENT);
    }
    let (stored, ty, data) =
        advapi32::registry_value_info(key, name, index).map_err(|e| registry_error(key, e))?;
    // Queries retain the spelling the caller supplied. Enumeration reports
    // the stored name. No implicit NUL is appended to the name or the data.
    let text = wide(name.unwrap_or(&stored));
    let chars = u32::try_from(text.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    let bytes = u32::try_from(data.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    let named = matches!(class, 0 | 1 | 3);
    let full = 20u32
        .checked_add(chars)
        .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
    let offset = if class == 3 {
        full.checked_next_multiple_of(8)
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?
    } else {
        full
    };
    let header = match class {
        0 => dwords(&[0, ty, chars]),
        1 | 3 => dwords(&[0, ty, offset, bytes, chars]),
        2 => dwords(&[0, ty, bytes]),
        4 => dwords(&[ty, bytes]),
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    let padding = [0u8; 7];
    let parts: [&[u8]; 4] = [
        &header,
        if named { &text } else { &[] },
        &padding[..(offset - full) as usize],
        if class == 0 { &[] } else { &data },
    ];
    // Wine returns BUFFER_OVERFLOW on a short enumeration, including
    // an empty probe. Direct queries distinguish a missing fixed prefix.
    let minimum = if name.is_some() { header.len() } else { 0 };
    publish(out, len, result, minimum, &parts)
}

pub unsafe extern "win64" fn NtQueryValueKey(
    key: HANDLE,
    name: *const UNICODE_STRING,
    class: u32,
    info: *mut u8,
    len: u32,
    result: *mut u32,
) -> NTSTATUS {
    let name = match counted(name, true) {
        Ok(name) => name,
        Err(status) => return status,
    };
    value_info(key, Some(&name), 0, class, info, len, result).unwrap_or_else(|s| s)
}

pub unsafe extern "win64" fn NtEnumerateValueKey(
    key: HANDLE,
    index: u32,
    class: u32,
    info: *mut u8,
    len: u32,
    result: *mut u32,
) -> NTSTATUS {
    if index == u32::MAX {
        return STATUS_NO_MORE_ENTRIES;
    }
    value_info(key, None, index, class, info, len, result).unwrap_or_else(|s| s)
}

unsafe fn default_value(
    key: HANDLE,
    ty: *mut u32,
    out: *mut u8,
    len: *mut u32,
) -> Result<NTSTATUS, NTSTATUS> {
    let capacity = if len.is_null() {
        0
    } else {
        writable(len.cast(), 4)?;
        u32::from_le_bytes(read(len.cast())?)
    };
    if !ty.is_null() {
        writable(ty.cast(), 4)?;
    }
    let (_, kind, data) =
        advapi32::registry_value_info(key, Some(""), 0).map_err(|e| registry_error(key, e))?;
    let size = u32::try_from(data.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    if capacity >= size {
        write(out, &data)?;
    }
    if !len.is_null() {
        write(len.cast(), &size.to_le_bytes())?;
    }
    if !ty.is_null() {
        write(ty.cast(), &kind.to_le_bytes())?;
    }
    Ok(if capacity < size {
        STATUS_BUFFER_OVERFLOW
    } else {
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn RtlpNtQueryValueKey(
    key: HANDLE,
    ty: *mut u32,
    out: *mut u8,
    len: *mut u32,
    _reserved: *mut c_void,
) -> NTSTATUS {
    default_value(key, ty, out, len).unwrap_or_else(|s| s)
}

/// KEY_VALUE_ENTRY on Win64 is 24 bytes. Its first field is a pointer
/// to a counted name, then three output DWORDs and four bytes of padding.
/// Capture every name before publishing anything and read the requested
/// values under a single registry lock. Each occurrence of a duplicate
/// name has a separate output offset.
unsafe fn multiple(
    key: HANDLE,
    entries: *mut u8,
    count: u32,
    buffer: *mut u8,
    length: *mut u32,
    required: *mut u32,
) -> Result<NTSTATUS, NTSTATUS> {
    const STRIDE: usize = 24;
    if count > 65536 {
        return Err(STATUS_INSUFFICIENT_RESOURCES);
    }
    if count > 0 && (entries as usize & 3 != 0 || buffer as usize & 3 != 0) {
        return Err(STATUS_DATATYPE_MISALIGNMENT);
    }
    let capacity = u32::from_le_bytes(read(length.cast())?);
    writable(length.cast(), 4)?;
    if !required.is_null() {
        writable(required.cast(), 4)?;
    }
    let count = count as usize;
    writable(entries, STRIDE * count)?;
    let mut names = Vec::new();
    names
        .try_reserve_exact(count)
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    // Bound transient name snapshots as well as the guest entry count.
    // Repeated references to a long name must not require gigabytes of
    // private process memory before even validating this key.
    let mut name_budget: usize = 16 * 1024 * 1024;
    for i in 0..count {
        let address = usize::from_le_bytes(read(entries.add(i * STRIDE))?);
        let name = counted(address as *const UNICODE_STRING, true)?;
        name_budget = name_budget
            .checked_sub(name.len())
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        names.push(name);
    }
    let records =
        advapi32::registry_value_batch(key, &names).map_err(|e| registry_error(key, e))?;
    let mut needed = 0u32;
    let mut written = 0u32;
    let mut fields = Vec::new();
    fields
        .try_reserve_exact(count)
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    for (ty, bytes) in &records {
        let size = u32::try_from(bytes.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
        let offset = needed
            .checked_next_multiple_of(4)
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        needed = offset
            .checked_add(size)
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        if needed <= capacity {
            written = needed;
            fields.push([size, offset, *ty]);
        } else {
            fields.push([0; 3]);
        }
    }
    writable(buffer, written as usize)?;
    for (i, ((_, data), output)) in records.iter().zip(fields).enumerate() {
        if output[0] != 0 {
            write(buffer.add(output[1] as usize), data)?;
        }
        // Do not alter the name pointer or tail padding.
        let mut metadata = [0u8; 12];
        for (word, slot) in output.into_iter().zip(metadata.chunks_exact_mut(4)) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        write(entries.add(i * STRIDE + 8), &metadata)?;
    }
    if count > 0 {
        write(length.cast(), &written.to_le_bytes())?;
    }
    if !required.is_null() {
        write(required.cast(), &needed.to_le_bytes())?;
    }
    Ok(if needed > capacity {
        STATUS_BUFFER_OVERFLOW
    } else {
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtQueryMultipleValueKey(
    key: HANDLE,
    entries: *mut u8,
    count: u32,
    buffer: *mut u8,
    length: *mut u32,
    required: *mut u32,
) -> NTSTATUS {
    multiple(key, entries, count, buffer, length, required).unwrap_or_else(|s| s)
}
