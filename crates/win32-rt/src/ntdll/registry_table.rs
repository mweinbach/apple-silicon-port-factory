//! Read-only RTL query tables. Adapted from Wine 12.0-rc2
//! dlls/ntdll/reg.c, dlls/ntdll/tests/reg.c and include/winternl.h.
//! Copyright 1999 Juergen Schmied, 2000 Alexandre Julliard,
//! 2005 Ivan Leo Puoti and Laurent Pinchart.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Use the WDK RTL_QUERY_REGISTRY_TYPECHECK contract even for the base
//! spelling. All guest keys are writable by the guest. None has the trust
//! guarantees of a native Windows system hive. A missing check returns an
//! error here instead of raising a Windows user-mode exception.
//! https://learn.microsoft.com/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlqueryregistryvalues

use super::registry::{
    decode, query_root, query_subkey, read, registry_error, writable, write, QueryKey,
    STATUS_INSUFFICIENT_RESOURCES,
};
use super::{
    rtl_heap::valid_enumerator, user_security::ntstatus, RtlExpandEnvironmentStrings,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use crate::{advapi32, heap};
use std::ffi::c_void;
use std::ptr::null;

const SUBKEY: u32 = 1;
const TOPKEY: u32 = 2;
const REQUIRED: u32 = 4;
const NOVALUE: u32 = 8;
const NOEXPAND: u32 = 0x10;
const DIRECT: u32 = 0x20;
const DELETE: u32 = 0x40;
const TYPECHECK: u32 = 0x100;
const OPTIONAL: u32 = 0x8000_0000;
const REG_NONE: u32 = 0;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_DWORD_BIG_ENDIAN: u32 = 5;
const REG_LINK: u32 = 6;
const REG_MULTI_SZ: u32 = 7;
const REG_QWORD: u32 = 11;
const STATUS_DATA_OVERRUN: NTSTATUS = 0xc000_003cu32 as i32;

// The ABI has no table length. Cap the walk, cumulative snapshot bytes and
// callback fan-out independently, including expansion of MULTI_SZ values.
const MAX_ENTRIES: usize = 1024;
const MAX_VALUES: usize = 65536;
const MAX_BYTES: usize = 16 << 20;
const MAX_WCHARS: usize = u16::MAX as usize / 2;

struct Entry {
    callback: usize,
    flags: u32,
    name: Option<String>,
    output: *mut u8,
    ty: u32,
    default: *const u8,
    len: usize,
}

impl Entry {
    unsafe fn load(at: *const u8) -> Result<Option<Self>, NTSTATUS> {
        // Win64 RTL_QUERY_REGISTRY_TABLE. Never assume the table or its
        // pointer fields are naturally aligned.
        let callback = usize::from_le_bytes(read(at)?);
        let name = usize::from_le_bytes(read(at.wrapping_add(16))?);
        if callback == 0 && name == 0 {
            return Ok(None);
        }
        let flags = u32::from_le_bytes(read(at.wrapping_add(8))?);
        if flags & DELETE != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let output = usize::from_le_bytes(read(at.wrapping_add(24))?) as *mut u8;
        let ty = u32::from_le_bytes(read(at.wrapping_add(32))?);
        if flags & !(SUBKEY | TOPKEY | REQUIRED | NOVALUE | NOEXPAND | DIRECT | TYPECHECK) != 0
            || ty & 0x00ff_ff00 != 0
            || (flags & SUBKEY != 0 && name == 0)
            || (flags & DIRECT != 0
                && (flags & (TYPECHECK | SUBKEY) != TYPECHECK
                    || callback != 0
                    || name == 0
                    || output.is_null()))
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if callback != 0 && (callback < 0x10000 || !valid_enumerator(callback)) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let name = if name == 0 {
            None
        } else {
            let max = if flags & SUBKEY != 0 { 32768 } else { 16384 };
            Some(decode(
                &memory::read_terminated_bytes::<2>(name, max).map_err(ntstatus)?,
            )?)
        };
        Ok(Some(Self {
            callback,
            flags,
            name,
            output,
            ty,
            default: usize::from_le_bytes(read(at.wrapping_add(40))?) as *const u8,
            len: u32::from_le_bytes(read(at.wrapping_add(48))?) as usize,
        }))
    }
}

// A custom environment block and a MULTI_SZ both end with an empty row.
// Copy to local storage before passing the block to the environment reader.
// UTF-16 payloads remain opaque, including unpaired surrogate code units.
fn strings(source: *const u8, multi: bool) -> Result<Vec<u8>, NTSTATUS> {
    let mut result = Vec::new();
    loop {
        let row = memory::read_terminated_bytes::<2>(
            (source as usize)
                .checked_add(result.len())
                .ok_or(STATUS_ACCESS_VIOLATION)?,
            MAX_WCHARS - result.len() / 2,
        )
        .map_err(ntstatus)?;
        result.extend_from_slice(&row);
        result.extend_from_slice(&[0, 0]);
        if !multi || row.is_empty() {
            return Ok(result);
        }
        if result.len() / 2 == MAX_WCHARS {
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
    }
}

unsafe fn expand(environment: *const u16, data: &[u8]) -> Result<Vec<u8>, NTSTATUS> {
    let input_units = data.chunks_exact(2).take_while(|u| *u != [0, 0]).count();
    if input_units > MAX_WCHARS {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    let env = if environment.is_null() {
        None
    } else {
        Some(strings(environment.cast(), true)?)
    };
    let env = env.as_ref().map_or(null(), |v| v.as_ptr().cast());
    let mut output = vec![0u8; MAX_WCHARS * 2];
    let mut required = 0;
    let status = RtlExpandEnvironmentStrings(
        env,
        data.as_ptr().cast(),
        input_units,
        output.as_mut_ptr().cast(),
        MAX_WCHARS,
        &mut required,
    );
    if status != STATUS_SUCCESS {
        return Err(status);
    }
    output.truncate(required * 2);
    Ok(output)
}

unsafe fn direct_string(out: *mut u8, data: &[u8]) -> Result<(), NTSTATUS> {
    let size = u16::try_from(data.len()).map_err(|_| STATUS_BUFFER_TOO_SMALL)?;
    let length = (size - 2).to_le_bytes();
    let buffer = usize::from_le_bytes(read(out.wrapping_add(8))?);
    writable(out, 16)?;
    if buffer != 0 {
        if u16::from_le_bytes(read(out.add(2))?) < size {
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
        if buffer < (out as usize).saturating_add(16)
            && (out as usize) < buffer.saturating_add(data.len())
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        write(buffer as *mut u8, data)?;
        return write(out, &length);
    }

    // Match RtlFreeUnicodeString's allocator. Do not publish a partially
    // initialized buffer or overwrite the descriptor's alignment padding.
    let allocation = heap::alloc(data.len(), false);
    if allocation.is_null() {
        return Err(STATUS_NO_MEMORY);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), allocation.cast::<u8>(), data.len());
    let result = write(out.add(2), &size.to_le_bytes())
        .and_then(|_| write(out, &length))
        .and_then(|_| write(out.add(8), &(allocation as usize).to_le_bytes()));
    if result.is_err() {
        heap::free(allocation);
    }
    result
}

unsafe fn direct_binary(out: *mut u8, ty: u32, data: &[u8]) -> Result<(), NTSTATUS> {
    // A maliciously long DWORD would otherwise reinterpret the destination
    // DWORD as a buffer capacity and overwrite adjacent application data.
    if (matches!(ty, REG_DWORD | REG_DWORD_BIG_ENDIAN) && data.len() != 4)
        || (ty == REG_QWORD && data.len() != 8)
    {
        return Err(STATUS_DATA_OVERRUN);
    }
    if data.len() <= 4 {
        return write(out, data);
    }
    let capacity = i32::from_le_bytes(read(out)?);
    let prefix = if capacity < 0 { 0 } else { 8 };
    let size = data.len() + prefix;
    if (capacity.unsigned_abs() as usize) < size {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    writable(out, size)?;
    write(out.add(prefix), data)?;
    if prefix != 0 {
        write(out.add(4), &ty.to_le_bytes())?;
        write(out, &(data.len() as u32).to_le_bytes())?;
    }
    Ok(())
}

struct Query {
    context: *mut c_void,
    environment: *const u16,
    bytes: usize,
    values: usize,
    callbacks: usize,
}

impl Query {
    fn charge(&mut self, bytes: usize) -> Result<(), NTSTATUS> {
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        Ok(())
    }

    unsafe fn callback(
        &mut self,
        entry: &Entry,
        name: Option<&str>,
        ty: u32,
        mut data: Option<&mut [u8]>,
    ) -> Result<(), NTSTATUS> {
        self.callbacks = self
            .callbacks
            .checked_sub(1)
            .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        // The previous call may have unloaded its image or changed the
        // target protection. Never route untrusted addresses to host code.
        if entry.callback < 0x10000 || !valid_enumerator(entry.callback) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if !crate::has_guest_dispatcher() {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let mut label = name.map(|n| n.encode_utf16().chain([0]).collect::<Vec<_>>());
        let name = label.as_mut().map_or(0, |v| v.as_mut_ptr() as u64);
        let len = data.as_ref().map_or(0, |v| v.len());
        let bytes = data
            .as_mut()
            .filter(|v| !v.is_empty())
            .map_or(0, |v| v.as_mut_ptr() as u64);
        let result = crate::call_guest8(
            entry.callback,
            name,
            ty as u64,
            bytes,
            len as u64,
            self.context as u64,
            entry.output as u64,
            0,
            0,
        ) as NTSTATUS;
        if result == STATUS_BUFFER_TOO_SMALL || result >= 0 {
            Ok(())
        } else {
            Err(result)
        }
    }

    unsafe fn report(
        &mut self,
        entry: &Entry,
        name: &str,
        mut ty: u32,
        mut data: Vec<u8>,
    ) -> Result<(), NTSTATUS> {
        if entry.flags & TYPECHECK != 0 && (entry.ty >> 24) != ty {
            return Err(STATUS_OBJECT_TYPE_MISMATCH);
        }
        if entry.flags & DIRECT == 0 && entry.callback == 0 {
            return Ok(());
        }
        let text = matches!(ty, REG_SZ | REG_EXPAND_SZ | REG_LINK | REG_MULTI_SZ);
        if text && data.len() & 1 != 0 {
            return Err(STATUS_DATA_OVERRUN);
        }
        if ty == REG_MULTI_SZ {
            while !data.ends_with(&[0; 4]) {
                data.extend_from_slice(&[0, 0]);
            }
        }
        if entry.flags & NOEXPAND == 0 {
            if ty == REG_EXPAND_SZ {
                data = expand(self.environment, &data)?;
                self.charge(data.len())?;
                ty = REG_SZ;
            } else if ty == REG_MULTI_SZ {
                if entry.flags & DIRECT != 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let mut rest = data.as_mut_slice();
                while let Some(n) = rest.chunks_exact(2).position(|unit| unit == [0, 0]) {
                    if n == 0 {
                        break;
                    }
                    let (part, tail) = rest.split_at_mut((n + 1) * 2);
                    self.callback(entry, Some(name), REG_SZ, Some(part))?;
                    rest = tail;
                }
                return Ok(());
            }
        }
        if entry.flags & DIRECT == 0 {
            self.callback(entry, Some(name), ty, Some(&mut data))
        } else if text {
            if !data.ends_with(&[0, 0]) {
                data.extend_from_slice(&[0, 0]);
            }
            direct_string(entry.output, &data)
        } else {
            direct_binary(entry.output, ty, &data)
        }
    }

    unsafe fn missing(&mut self, entry: &Entry, name: &str) -> Result<(), NTSTATUS> {
        let ty = entry.ty & 0xff;
        if ty == REG_NONE {
            return if entry.flags & REQUIRED != 0 {
                Err(STATUS_OBJECT_NAME_NOT_FOUND)
            } else {
                Ok(())
            };
        }
        if entry.default.is_null() {
            return Err(STATUS_DATA_OVERRUN);
        }
        let data =
            if entry.len == 0 && matches!(ty, REG_SZ | REG_EXPAND_SZ | REG_LINK | REG_MULTI_SZ) {
                let bytes = strings(entry.default, ty == REG_MULTI_SZ)?;
                self.charge(bytes.len())?;
                bytes
            } else {
                self.charge(entry.len)?;
                if !memory::guest_io_accessible(entry.default as usize, entry.len, false) {
                    return Err(STATUS_ACCESS_VIOLATION);
                }
                let mut bytes = vec![0u8; entry.len];
                if !bytes.is_empty() {
                    memory::read_guest_io_bytes(entry.default, &mut bytes)
                        .map_err(|_| STATUS_ACCESS_VIOLATION)?;
                }
                bytes
            };
        self.report(entry, name, ty, data)
    }

    unsafe fn visit(&mut self, key: Option<HANDLE>, entry: &Entry) -> Result<(), NTSTATUS> {
        let name = if entry.flags & SUBKEY != 0 {
            None
        } else {
            entry.name.as_deref()
        };
        if name.is_none() && entry.flags & NOVALUE != 0 {
            return self.callback(entry, None, REG_NONE, None);
        }
        if entry.flags & SUBKEY != 0 && entry.callback == 0 {
            return Ok(());
        }
        // One bounded, coherent snapshot per table entry. Release the
        // registry lock before calling out. The next entry sees any changes.
        let records = match key {
            None => Vec::new(),
            Some(h) => match advapi32::registry_values_snapshot(h, name, self.values, self.bytes) {
                Ok(records) => records,
                Err(2) if name.is_some() => Vec::new(),
                Err(error) => return Err(registry_error(h, error)),
            },
        };
        if records.is_empty() {
            return match name {
                Some(name) => self.missing(entry, name),
                None if entry.flags & REQUIRED != 0 => Err(STATUS_OBJECT_NAME_NOT_FOUND),
                None => Ok(()),
            };
        }
        self.values -= records.len();
        for (stored, ty, data) in records {
            self.charge(stored.encode_utf16().count() * 2 + data.len())?;
            self.report(entry, name.unwrap_or(&stored), ty, data)?;
        }
        Ok(())
    }

    unsafe fn run(
        &mut self,
        relative: u32,
        path: *const u16,
        table: *mut c_void,
    ) -> Result<(), NTSTATUS> {
        if path.is_null() || table.is_null() || relative & !0xc000_0007 != 0 || (relative & 7) > 5 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let root = match query_root(relative, path) {
            Ok(key) => Some(key),
            Err(STATUS_OBJECT_NAME_NOT_FOUND) if relative & OPTIONAL != 0 => None,
            Err(error) => return Err(error),
        };
        let top = root.as_ref().map(|k| k.handle);
        enum Location {
            Top,
            Child(QueryKey),
            Missing,
        }
        let mut current = Location::Top;
        for i in 0..MAX_ENTRIES {
            let Some(entry) = Entry::load(table.cast::<u8>().wrapping_add(i * 56))? else {
                return Ok(());
            };
            if entry.flags & SUBKEY != 0 {
                let name = entry.name.as_deref().ok_or(STATUS_INVALID_PARAMETER)?;
                let key = top
                    .ok_or(STATUS_OBJECT_NAME_NOT_FOUND)
                    .and_then(|h| query_subkey(h, name));
                current = match key {
                    Ok(k) => Location::Child(k),
                    Err(STATUS_OBJECT_NAME_NOT_FOUND) if entry.flags & REQUIRED == 0 => {
                        Location::Missing
                    }
                    Err(error) => return Err(error),
                };
            } else if entry.flags & TOPKEY != 0 {
                current = Location::Top;
            }
            let key = match &current {
                Location::Top => top,
                Location::Child(k) => Some(k.handle),
                Location::Missing => None,
            };
            self.visit(key, &entry)?;
        }
        Err(STATUS_INVALID_PARAMETER)
    }
}

pub unsafe extern "win64" fn RtlQueryRegistryValues(
    relative: u32,
    path: *const u16,
    table: *mut c_void,
    context: *mut c_void,
    environment: *const u16,
) -> NTSTATUS {
    Query {
        context,
        environment,
        bytes: MAX_BYTES,
        values: MAX_VALUES,
        callbacks: MAX_VALUES,
    }
    .run(relative, path, table)
    .err()
    .unwrap_or(STATUS_SUCCESS)
}

// Wine 12.0-rc2 ntdll.spec gives both spellings the same five-argument ABI.
pub use RtlQueryRegistryValues as RtlQueryRegistryValuesEx;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::RegSetValueExW;
    use crate::ntdll::registry::{
        tests::{fixture, z},
        wide,
    };
    use crate::ntdll::{RtlFreeUnicodeString, UNICODE_STRING};
    use std::ptr::null_mut;

    const HANDLE_PATH: u32 = 0x4000_0000;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Row {
        callback: usize,
        flags: u32,
        name: *const u16,
        output: *mut u8,
        ty: u32,
        fallback: *const u8,
        len: u32,
    }

    fn direct(name: &[u16], ty: u32, destination: *mut u8) -> Row {
        Row {
            flags: DIRECT | TYPECHECK,
            name: name.as_ptr(),
            output: destination,
            ty: ty << 24,
            ..Row::default()
        }
    }

    unsafe fn query(key: HANDLE, rows: &[Row], environment: *const u16) -> NTSTATUS {
        assert_eq!(size_of::<Row>(), 56);
        let mut table = vec![0u8; 56 * (rows.len() + 1) + 1];
        let base = table.as_mut_ptr().add(1);
        for (index, row) in rows.iter().enumerate() {
            base.add(index * 56).cast::<Row>().write_unaligned(*row);
        }
        RtlQueryRegistryValues(
            HANDLE_PATH,
            key.cast(),
            base.cast(),
            null_mut(),
            environment,
        )
    }

    #[test]
    fn typed_queries_fallback_and_required_stop_in_order() {
        unsafe {
            let f = fixture("Table");
            let (known, absent) = (z("mIx"), z("Absent"));
            let mut bytes = [0xa5; 14];
            let found = direct(&known, 3, bytes.as_mut_ptr().add(1));
            let fallback: u32 = 0x04030201;
            let missing = Row {
                ty: REG_DWORD << 24 | REG_DWORD,
                fallback: (&fallback as *const u32).cast(),
                len: 4,
                ..direct(&absent, REG_DWORD, bytes.as_mut_ptr().add(5))
            };
            let required = Row {
                flags: DIRECT | TYPECHECK | REQUIRED,
                ..direct(&absent, REG_DWORD, bytes.as_mut_ptr().add(9))
            };
            let after = direct(&known, 3, bytes.as_mut_ptr().add(9));
            assert_eq!(
                query(f.key, &[found, missing, required, after], null()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(
                bytes,
                [0xa5, 1, 2, 3, 0xa5, 1, 2, 3, 4, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5]
            );
            // The borrowed key remains live on both success and failure.
            assert_eq!(query(f.key, &[after], null()), STATUS_SUCCESS);
            assert_eq!(&bytes[9..], &[1, 2, 3, 0xa5, 0xa5]);
            assert_eq!(query(f.key, &[], null()), STATUS_SUCCESS);

            type QueryFn = unsafe extern "win64" fn(
                u32,
                *const u16,
                *mut c_void,
                *mut c_void,
                *const u16,
            ) -> NTSTATUS;
            let _: QueryFn = RtlQueryRegistryValues;
            let _: QueryFn = RtlQueryRegistryValuesEx;
            let mut table = [found, Row::default()];
            for name in ["RtlQueryRegistryValues", "RtlQueryRegistryValuesEx"] {
                let func: QueryFn = std::mem::transmute(crate::lookup("ntdll.dll", name).unwrap());
                bytes.fill(0x99);
                assert_eq!(
                    func(
                        5,
                        z(&f.name).as_ptr(),
                        table.as_mut_ptr().cast(),
                        null_mut(),
                        null()
                    ),
                    0
                );
                assert_eq!(&bytes[..5], &[0x99, 1, 2, 3, 0x99]);
            }
        }
    }

    #[test]
    fn invalid_flags_types_callbacks_and_data_never_reach_later_entries() {
        unsafe {
            let f = fixture("TableReject");
            let (known, absent) = (z("Mix"), z("Absent"));
            let mut bytes = [0x55; 12];
            let first = direct(&known, 3, bytes.as_mut_ptr().add(1));
            let after = direct(&known, 3, bytes.as_mut_ptr().add(6));
            let invalid = Row {
                name: absent.as_ptr(),
                ty: REG_DWORD << 24 | REG_DWORD,
                fallback: bytes.as_ptr(),
                len: 6,
                ..first
            };
            for (bad, status) in [
                (
                    Row {
                        flags: DIRECT,
                        ..first
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    Row {
                        flags: DIRECT | TYPECHECK | DELETE,
                        ..first
                    },
                    STATUS_NOT_SUPPORTED,
                ),
                (
                    Row {
                        flags: 0x1000,
                        ..first
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    Row {
                        ty: REG_DWORD << 24,
                        ..first
                    },
                    STATUS_OBJECT_TYPE_MISMATCH,
                ),
                (
                    Row {
                        callback: 1,
                        flags: NOVALUE,
                        ..Row::default()
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    Row {
                        callback: bytes.as_ptr() as usize,
                        name: known.as_ptr(),
                        ..Row::default()
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    Row {
                        callback: 1,
                        ..first
                    },
                    STATUS_INVALID_PARAMETER,
                ),
                (
                    Row {
                        output: 1usize as *mut u8,
                        ..first
                    },
                    STATUS_ACCESS_VIOLATION,
                ),
                (invalid, STATUS_DATA_OVERRUN),
                (
                    Row {
                        fallback: null(),
                        ..invalid
                    },
                    STATUS_DATA_OVERRUN,
                ),
                (
                    Row {
                        len: u32::MAX,
                        ..invalid
                    },
                    STATUS_INSUFFICIENT_RESOURCES,
                ),
            ] {
                assert_eq!(query(f.key, &[bad, after], null()), status);
                assert_eq!(bytes, [0x55; 12]);
            }
        }
    }

    #[test]
    fn subkey_scope_expansion_and_unicode_storage_use_guest_data() {
        unsafe {
            let f = fixture("TableStrings");
            let child = query_subkey(f.key, "Child").unwrap();
            let (branch, name, root_value) = (z("Child"), z("Expand"), z("Mix"));
            // A read-only NT key cannot create or modify this value. Open a
            // Win32 write handle only for setting up the isolated fixture.
            let mut writer = null_mut();
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    f.key,
                    branch.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    2,
                    null_mut(),
                    &mut writer,
                    null_mut()
                ),
                0
            );
            let data = wide("%LOCAL%\\File\0");
            assert_eq!(
                RegSetValueExW(
                    writer,
                    name.as_ptr(),
                    0,
                    REG_EXPAND_SZ,
                    data.as_ptr(),
                    data.len() as u32
                ),
                0
            );
            assert_eq!(crate::advapi32::RegCloseKey(writer), 0);
            let sub = Row {
                flags: SUBKEY | REQUIRED,
                name: branch.as_ptr(),
                ..Row::default()
            };
            let mut desc = [0u8; 18];
            let out = desc.as_mut_ptr().add(1);
            let get = direct(&name, REG_EXPAND_SZ, out);
            let mut top = [0u8; 3];
            let reset = Row {
                flags: TOPKEY | DIRECT | TYPECHECK,
                ..direct(&root_value, 3, top.as_mut_ptr())
            };
            let mut env = vec![0x77];
            env.extend(wide("EXTRA=Y\0Local=Z:\0\0"));
            let block = env.as_ptr().add(1).cast();
            assert_eq!(query(f.key, &[sub, get, reset], block), STATUS_SUCCESS);
            assert_eq!(top, [1, 2, 3]);
            let loaded = out.cast::<UNICODE_STRING>().read_unaligned();
            let expected = wide("Z:\\File\0");
            assert_eq!(loaded.len as usize, expected.len() - 2);
            assert_eq!(loaded.max as usize, expected.len());
            assert_eq!(
                std::slice::from_raw_parts(loaded.buf.cast::<u8>(), expected.len()),
                expected
            );
            RtlFreeUnicodeString(out.cast());
            let mut buffer = [0xa5; 48];
            desc[3..5].copy_from_slice(&2u16.to_le_bytes());
            desc[9..17].copy_from_slice(&(buffer.as_mut_ptr().add(1) as usize).to_le_bytes());
            let raw = Row {
                flags: get.flags | NOEXPAND,
                ..get
            };
            assert_eq!(query(child.handle, &[raw], null()), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(buffer, [0xa5; 48]);
            desc[3..5].copy_from_slice(&(data.len() as u16).to_le_bytes());
            assert_eq!(query(child.handle, &[raw], null()), STATUS_SUCCESS);
            assert_eq!(&buffer[1..1 + data.len()], data);
            assert_eq!([buffer[0], buffer[1 + data.len()]], [0xa5; 2]);
            assert_eq!(
                query(child.handle, &[get], 1usize as *const u16),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn multi_sz_repair_and_binary_capacity_forms_are_bounded() {
        unsafe {
            let f = fixture("TableSized");
            let (name, list) = (z("Count"), z("List"));
            let number = 0x1234567812345678u64.to_le_bytes();
            let text = wide("A\0BC");
            assert_eq!(
                RegSetValueExW(f.key, name.as_ptr(), 0, REG_QWORD, number.as_ptr(), 8),
                0
            );
            assert_eq!(
                RegSetValueExW(
                    f.key,
                    list.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    text.as_ptr(),
                    text.len() as u32
                ),
                0
            );
            let mut raw = [0xa5; 18];
            let data = raw.as_mut_ptr().add(1);
            let value = direct(&name, REG_QWORD, data);
            raw[1..5].copy_from_slice(&15i32.to_le_bytes());
            assert_eq!(query(f.key, &[value], null()), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(&raw[5..], &[0xa5; 13]);
            raw[1..5].copy_from_slice(&16i32.to_le_bytes());
            assert_eq!(query(f.key, &[value], null()), STATUS_SUCCESS);
            assert_eq!(&raw[1..9], &[8, 0, 0, 0, 11, 0, 0, 0]);
            assert_eq!(&raw[9..17], number);
            raw[1..5].copy_from_slice(&(-8i32).to_le_bytes());
            assert_eq!(query(f.key, &[value], null()), STATUS_SUCCESS);
            assert_eq!(&raw[1..9], number);
            assert_eq!([raw[0], raw[17]], [0xa5; 2]);
            let mut desc = UNICODE_STRING {
                len: 0,
                max: 16,
                buf: data.cast(),
            };
            let multi = direct(
                &list,
                REG_MULTI_SZ,
                (&mut desc as *mut UNICODE_STRING).cast(),
            );
            assert_eq!(query(f.key, &[multi], null()), STATUS_INVALID_PARAMETER);
            let multi = Row {
                flags: multi.flags | NOEXPAND,
                ..multi
            };
            assert_eq!(query(f.key, &[multi], null()), STATUS_SUCCESS);
            assert_eq!(desc.len, 10);
            assert_eq!(&raw[1..13], wide("A\0BC\0\0"));
        }
    }
}
