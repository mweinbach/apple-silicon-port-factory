//! NT RTL Registry Transaction (RXact) backend over the in-process guest hive.
//!
//! Corroborated Win64 layouts, operation codes and recovery protocol follow:
//! - ReactOS Runtime Library `sdk/lib/rtl/rxact.c` (MIT, Copyright 2014 Timo Kreuzer)
//! - ReactOS `dll/ntdll/def/ntdll.spec` and System Informer `phnt/include/ntrtl.h`
//! - Wine 12.0-rc2 `include/ntstatus.h` (`STATUS_RXACT_*` constants)
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! All state resides strictly in the process-local guest heap and guest
//! registry (`advapi32::registry()`). No host registry, external process or
//! on-disk REGF hive is touched.

use super::registry::{
    decode, read, registry_error, writable, write, STATUS_INSUFFICIENT_RESOURCES,
    STATUS_NAME_TOO_LONG,
};
use super::{
    NtDeleteKey, NtFlushKey, RtlAllocateHeap, RtlFreeHeap, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_INVALID,
    STATUS_SUCCESS, STATUS_UNKNOWN_REVISION, UNICODE_STRING,
};
use crate::advapi32::{self, RxactCommitAction, RxactCommitError};
use crate::handles;
use crate::heap;
use crate::kernel32::memory;
use crate::strings;
use crate::teb;
use crate::types::{HANDLE, NTSTATUS};
use std::ffi::c_void;
use std::ptr::null_mut;

// NTSTATUS codes from Wine 12.0-rc2 include/ntstatus.h and Windows NT ntstatus.h.
const STATUS_RXACT_COMMITTED: NTSTATUS = 0x0000_010A;
const STATUS_RXACT_STATE_CREATED: NTSTATUS = 0x4000_0004;
const STATUS_RXACT_COMMIT_NECESSARY: NTSTATUS = 0x8000_0018u32 as i32;
const STATUS_RXACT_INVALID_STATE: NTSTATUS = 0xC000_011Cu32 as i32;
const STATUS_CANNOT_DELETE: NTSTATUS = 0xC000_0121u32 as i32;

// Registry constants.
const REG_NONE: u32 = 0;
const REG_BINARY: u32 = 3;
const REG_CREATED_NEW_KEY: u32 = 1;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_SET_VALUE: u32 = 0x0000_0002;
const DELETE: u32 = 0x0001_0000;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const INVALID_HANDLE_VALUE: HANDLE = usize::MAX as HANDLE;

// Corroborated Win64 RXact constants and binary layout sizes:
// - RXACT_INFO    : { u32 Revision, u32 Unknown1, u32 Unknown2 } = 12 bytes
// - RXACT_DATA    : { u32 ActionCount, u32 BufferSize, u32 CurrentSize } = 12 bytes
// - RXACT_CONTEXT : { HANDLE RootDirectory (0), HANDLE KeyHandle (8),
//                     u8 CanUseHandles (16), [u8; 7] pad, PRXACT_DATA Data (24) } = 32 bytes
// - RXACT_ACTION  : { u32 Size (0), u32 Type (4), UNICODE_STRING KeyName (8..24),
//                     UNICODE_STRING ValueName (24..40), HANDLE KeyHandle (40..48),
//                     u32 ValueType (48..52), u32 ValueDataSize (52..56),
//                     PVOID ValueData (56..64) } = 64 bytes
const RXACT_REVISION: u32 = 1;
const RXACT_INFO_SIZE: usize = 12;
const RXACT_DATA_SIZE: usize = 12;
const RXACT_CONTEXT_SIZE: usize = 32;
const RXACT_ACTION_SIZE: usize = 64;

const RXACT_DELETE_KEY: u32 = 1;
const RXACT_SET_VALUE_KEY: u32 = 2;

// Explicit resource bounds aligned with ntdll/registry*.rs.
const RXACT_DEFAULT_BUFFER_SIZE: usize = 4 * 4096; // 4 * PAGE_SIZE
const RXACT_MAX_LOG_BYTES: usize = 16 << 20; // 16 MiB (same bound as NtSetValueKey)
const RXACT_MAX_ACTIONS: u32 = 4096;
const RXACT_MAX_VALUE_NAME_BYTES: usize = 16383 * 2;
const RXACT_MAX_VALUE_DATA_BYTES: usize = 16 << 20;

#[derive(Clone, Copy)]
struct RxactContext {
    root_directory: HANDLE,
    key_handle: HANDLE,
    can_use_handles: u8,
    data: *mut c_void,
}

#[derive(Clone, Copy)]
struct RxactDataHeader {
    action_count: u32,
    buffer_size: u32,
    current_size: u32,
}

fn align_up_4(len: usize) -> Option<usize> {
    len.checked_add(3).map(|n| n & !3)
}

fn status(result: Result<NTSTATUS, NTSTATUS>) -> NTSTATUS {
    match result {
        Ok(code) | Err(code) => code,
    }
}

unsafe fn heap_alloc_zeroed(size: usize) -> Result<*mut c_void, NTSTATUS> {
    let saved = teb::last_error();
    let ptr = RtlAllocateHeap(heap::process_heap(), heap::HEAP_ZERO_MEMORY, size);
    teb::set_last_error(saved);
    if ptr.is_null() {
        Err(STATUS_NO_MEMORY)
    } else {
        Ok(ptr)
    }
}

unsafe fn heap_free(ptr: *mut c_void) {
    if !ptr.is_null() {
        let saved = teb::last_error();
        let _ = RtlFreeHeap(heap::process_heap(), 0, ptr);
        teb::set_last_error(saved);
    }
}

unsafe fn read_context(ptr: *mut c_void) -> Result<RxactContext, NTSTATUS> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes = read::<RXACT_CONTEXT_SIZE>(ptr.cast())?;
    writable(ptr.cast(), RXACT_CONTEXT_SIZE)?;
    Ok(RxactContext {
        root_directory: usize::from_le_bytes(bytes[0..8].try_into().unwrap()) as HANDLE,
        key_handle: usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as HANDLE,
        can_use_handles: bytes[16],
        data: usize::from_le_bytes(bytes[24..32].try_into().unwrap()) as *mut c_void,
    })
}

unsafe fn write_context(ptr: *mut c_void, ctx: &RxactContext) -> Result<(), NTSTATUS> {
    let mut bytes = [0u8; RXACT_CONTEXT_SIZE];
    bytes[0..8].copy_from_slice(&(ctx.root_directory as usize).to_le_bytes());
    bytes[8..16].copy_from_slice(&(ctx.key_handle as usize).to_le_bytes());
    bytes[16] = ctx.can_use_handles;
    bytes[24..32].copy_from_slice(&(ctx.data as usize).to_le_bytes());
    write(ptr.cast(), &bytes)
}

unsafe fn read_data_header(ptr: *const c_void) -> Result<RxactDataHeader, NTSTATUS> {
    if ptr.is_null() {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    let bytes = read::<RXACT_DATA_SIZE>(ptr.cast())?;
    Ok(RxactDataHeader {
        action_count: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
        buffer_size: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        current_size: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
    })
}

unsafe fn write_data_header(ptr: *mut c_void, hdr: &RxactDataHeader) -> Result<(), NTSTATUS> {
    let mut bytes = [0u8; RXACT_DATA_SIZE];
    bytes[0..4].copy_from_slice(&hdr.action_count.to_le_bytes());
    bytes[4..8].copy_from_slice(&hdr.buffer_size.to_le_bytes());
    bytes[8..12].copy_from_slice(&hdr.current_size.to_le_bytes());
    write(ptr.cast(), &bytes)
}

fn validate_subkey_text(sub: &str) -> Result<(), NTSTATUS> {
    if sub.starts_with('\\') || sub.contains('/') || sub.contains(r"\\") || sub.contains('\0') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let trimmed = sub.strip_suffix('\\').unwrap_or(sub);
    if !trimmed.is_empty()
        && trimmed
            .split('\\')
            .any(|part| part.encode_utf16().count() > 255)
    {
        return Err(STATUS_NAME_TOO_LONG);
    }
    Ok(())
}

unsafe fn read_unicode_raw(
    input: *const UNICODE_STRING,
    is_value_name: bool,
) -> Result<Vec<u8>, NTSTATUS> {
    if input.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let desc = read::<16>(input.cast())?;
    let len = u16::from_le_bytes(desc[0..2].try_into().unwrap()) as usize;
    let max = u16::from_le_bytes(desc[2..4].try_into().unwrap()) as usize;
    let buf = usize::from_le_bytes(desc[8..16].try_into().unwrap());

    if (len & 1) != 0 || (max & 1) != 0 || len > max {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if is_value_name && len > RXACT_MAX_VALUE_NAME_BYTES {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    if buf == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(buf, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut raw = Vec::new();
    raw.try_reserve_exact(len).map_err(|_| STATUS_NO_MEMORY)?;
    raw.resize(len, 0);
    memory::read_guest_io_bytes(buf as *const u8, &mut raw).map_err(|_| STATUS_ACCESS_VIOLATION)?;

    let mut text = decode(&raw)?;
    if is_value_name {
        text.truncate(text.trim_end_matches('\0').len());
        if text.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
    } else {
        validate_subkey_text(&text)?;
    }
    Ok(raw)
}

unsafe fn read_value_payload(data: *const c_void, len: u32) -> Result<Vec<u8>, NTSTATUS> {
    let size = len as usize;
    if size == 0 {
        return Ok(Vec::new());
    }
    if size > RXACT_MAX_VALUE_DATA_BYTES {
        return Err(STATUS_INSUFFICIENT_RESOURCES);
    }
    if data.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(data as usize, size, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|_| STATUS_NO_MEMORY)?;
    out.resize(size, 0);
    memory::read_guest_io_bytes(data.cast(), &mut out).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(out)
}

unsafe fn snapshot_log_buffer(data_ptr: *const c_void) -> Result<Vec<u8>, NTSTATUS> {
    let hdr = read_data_header(data_ptr)?;
    let buf_size = hdr.buffer_size as usize;
    let cur_size = hdr.current_size as usize;
    if hdr.action_count > RXACT_MAX_ACTIONS
        || cur_size < RXACT_DATA_SIZE
        || buf_size < cur_size
        || buf_size > RXACT_MAX_LOG_BYTES
    {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    if !memory::guest_io_accessible(data_ptr as usize, cur_size, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut raw = Vec::new();
    raw.try_reserve_exact(cur_size)
        .map_err(|_| STATUS_NO_MEMORY)?;
    raw.resize(cur_size, 0);
    memory::read_guest_io_bytes(data_ptr.cast(), &mut raw).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(raw)
}

fn parse_log_actions(raw: &[u8]) -> Result<Vec<RxactCommitAction>, NTSTATUS> {
    if raw.len() < RXACT_DATA_SIZE || raw.len() > RXACT_MAX_LOG_BYTES {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    let action_count = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let buffer_size = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    let current_size = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
    if action_count > RXACT_MAX_ACTIONS
        || current_size < RXACT_DATA_SIZE
        || buffer_size < current_size
        || buffer_size > RXACT_MAX_LOG_BYTES
        || current_size > raw.len()
    {
        return Err(STATUS_RXACT_INVALID_STATE);
    }

    let mut actions = Vec::new();
    actions
        .try_reserve_exact(action_count as usize)
        .map_err(|_| STATUS_NO_MEMORY)?;

    let mut offset = RXACT_DATA_SIZE;
    for _ in 0..action_count {
        let rec_hdr_end = offset
            .checked_add(RXACT_ACTION_SIZE)
            .ok_or(STATUS_RXACT_INVALID_STATE)?;
        if rec_hdr_end > current_size {
            return Err(STATUS_RXACT_INVALID_STATE);
        }
        let rec = &raw[offset..rec_hdr_end];
        let rec_size = u32::from_le_bytes(rec[0..4].try_into().unwrap()) as usize;
        let action_type = u32::from_le_bytes(rec[4..8].try_into().unwrap());
        if rec_size < RXACT_ACTION_SIZE || (rec_size & 3) != 0 {
            return Err(STATUS_RXACT_INVALID_STATE);
        }
        let rec_end = offset
            .checked_add(rec_size)
            .ok_or(STATUS_RXACT_INVALID_STATE)?;
        if rec_end > current_size {
            return Err(STATUS_RXACT_INVALID_STATE);
        }

        let key_len = u16::from_le_bytes(rec[8..10].try_into().unwrap()) as usize;
        let key_max = u16::from_le_bytes(rec[10..12].try_into().unwrap()) as usize;
        let key_off = usize::try_from(u64::from_le_bytes(rec[16..24].try_into().unwrap()))
            .map_err(|_| STATUS_RXACT_INVALID_STATE)?;
        if (key_len & 1) != 0 || (key_max & 1) != 0 || key_len > key_max {
            return Err(STATUS_RXACT_INVALID_STATE);
        }
        let key_name = if key_len == 0 {
            String::new()
        } else {
            let key_end = key_off
                .checked_add(key_len)
                .ok_or(STATUS_RXACT_INVALID_STATE)?;
            if key_off < rec_hdr_end || key_end > rec_end {
                return Err(STATUS_RXACT_INVALID_STATE);
            }
            let text = decode(&raw[key_off..key_end]).map_err(|_| STATUS_RXACT_INVALID_STATE)?;
            validate_subkey_text(&text).map_err(|_| STATUS_RXACT_INVALID_STATE)?;
            text
        };

        let val_len = u16::from_le_bytes(rec[24..26].try_into().unwrap()) as usize;
        let val_max = u16::from_le_bytes(rec[26..28].try_into().unwrap()) as usize;
        let val_off = usize::try_from(u64::from_le_bytes(rec[32..40].try_into().unwrap()))
            .map_err(|_| STATUS_RXACT_INVALID_STATE)?;
        if (val_len & 1) != 0
            || (val_max & 1) != 0
            || val_len > val_max
            || val_len > RXACT_MAX_VALUE_NAME_BYTES
        {
            return Err(STATUS_RXACT_INVALID_STATE);
        }
        let value_name = if val_len == 0 {
            String::new()
        } else {
            let val_end = val_off
                .checked_add(val_len)
                .ok_or(STATUS_RXACT_INVALID_STATE)?;
            if val_off < rec_hdr_end || val_end > rec_end {
                return Err(STATUS_RXACT_INVALID_STATE);
            }
            let mut text =
                decode(&raw[val_off..val_end]).map_err(|_| STATUS_RXACT_INVALID_STATE)?;
            text.truncate(text.trim_end_matches('\0').len());
            if text.contains('\0') {
                return Err(STATUS_RXACT_INVALID_STATE);
            }
            text
        };

        let key_handle = usize::try_from(u64::from_le_bytes(rec[40..48].try_into().unwrap()))
            .map_err(|_| STATUS_RXACT_INVALID_STATE)? as HANDLE;
        let value_type = u32::from_le_bytes(rec[48..52].try_into().unwrap());
        let value_data_size = u32::from_le_bytes(rec[52..56].try_into().unwrap()) as usize;
        let value_data_off = usize::try_from(u64::from_le_bytes(rec[56..64].try_into().unwrap()))
            .map_err(|_| STATUS_RXACT_INVALID_STATE)?;

        match action_type {
            RXACT_DELETE_KEY => {
                actions.push(RxactCommitAction::DeleteKey {
                    key_name,
                    key_handle,
                });
            }
            RXACT_SET_VALUE_KEY => {
                if value_data_size > RXACT_MAX_VALUE_DATA_BYTES {
                    return Err(STATUS_RXACT_INVALID_STATE);
                }
                let mut value_data = Vec::new();
                if value_data_size > 0 {
                    let data_end = value_data_off
                        .checked_add(value_data_size)
                        .ok_or(STATUS_RXACT_INVALID_STATE)?;
                    if value_data_off < rec_hdr_end || data_end > rec_end {
                        return Err(STATUS_RXACT_INVALID_STATE);
                    }
                    value_data
                        .try_reserve_exact(value_data_size)
                        .map_err(|_| STATUS_NO_MEMORY)?;
                    value_data.extend_from_slice(&raw[value_data_off..data_end]);
                }
                actions.push(RxactCommitAction::SetValue {
                    key_name,
                    key_handle,
                    value_name,
                    value_type,
                    value_data,
                });
            }
            _ => return Err(STATUS_RXACT_INVALID_STATE),
        }

        offset = rec_end;
    }

    if offset != current_size {
        return Err(STATUS_RXACT_INVALID_STATE);
    }

    Ok(actions)
}

fn map_commit_error(err: RxactCommitError) -> NTSTATUS {
    match err {
        RxactCommitError::Win32(handle, code) => registry_error(handle, code),
        RxactCommitError::CannotDelete => STATUS_CANNOT_DELETE,
    }
}

unsafe fn set_reg_value(key: HANDLE, name: &str, ty: u32, data: &[u8]) -> Result<(), NTSTATUS> {
    advapi32::registry_native_access(key, KEY_SET_VALUE).map_err(|e| registry_error(key, e))?;
    let wide_name = strings::to_wide_z(name);
    let len = u32::try_from(data.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    let code = advapi32::RegSetValueExW(key, wide_name.as_ptr(), 0, ty, data.as_ptr(), len);
    if code == 0 {
        Ok(())
    } else {
        Err(registry_error(key, code))
    }
}

unsafe fn delete_reg_value(key: HANDLE, name: &str) -> Result<(), NTSTATUS> {
    advapi32::registry_native_access(key, KEY_SET_VALUE).map_err(|e| registry_error(key, e))?;
    let wide_name = strings::to_wide_z(name);
    let code = advapi32::RegDeleteValueW(key, wide_name.as_ptr());
    if code == 0 {
        Ok(())
    } else {
        Err(registry_error(key, code))
    }
}

unsafe fn initialize_rxact(
    root_directory: HANDLE,
    commit: u8,
    out_context: *mut *mut c_void,
) -> Result<NTSTATUS, NTSTATUS> {
    if out_context.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    write(out_context.cast(), &0usize.to_le_bytes())?;

    if root_directory.is_null() || root_directory == INVALID_HANDLE_VALUE {
        return Err(STATUS_INVALID_HANDLE);
    }

    let (key_handle, disposition) = advapi32::registry_native_key(
        root_directory,
        "RXACT",
        KEY_READ | KEY_WRITE | DELETE,
        false,
        Some(("", false)),
    )
    .map_err(|e| registry_error(root_directory, e))?;

    let context_ptr = match heap_alloc_zeroed(RXACT_CONTEXT_SIZE) {
        Ok(ptr) => ptr,
        Err(err) => {
            if disposition == REG_CREATED_NEW_KEY {
                let _ = NtDeleteKey(key_handle);
            }
            handles::close(key_handle);
            return Err(err);
        }
    };

    let ctx = RxactContext {
        root_directory,
        key_handle,
        can_use_handles: 1,
        data: null_mut(),
    };
    if let Err(err) = write_context(context_ptr, &ctx) {
        if disposition == REG_CREATED_NEW_KEY {
            let _ = NtDeleteKey(key_handle);
        }
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(err);
    }

    if disposition == REG_CREATED_NEW_KEY {
        let mut info = [0u8; RXACT_INFO_SIZE];
        info[0..4].copy_from_slice(&RXACT_REVISION.to_le_bytes());
        if let Err(err) = set_reg_value(key_handle, "", REG_NONE, &info) {
            let _ = NtDeleteKey(key_handle);
            handles::close(key_handle);
            heap_free(context_ptr);
            return Err(err);
        }
        if let Err(err) = write(out_context.cast(), &(context_ptr as usize).to_le_bytes()) {
            let _ = NtDeleteKey(key_handle);
            handles::close(key_handle);
            heap_free(context_ptr);
            return Err(err);
        }
        return Ok(STATUS_RXACT_STATE_CREATED);
    }

    // Existing RXACT subkey: verify default value holds revision 1 RXACT_INFO.
    let (_, _, info_bytes) = match advapi32::registry_value_info(key_handle, Some(""), 0) {
        Ok(v) => v,
        Err(e) => {
            handles::close(key_handle);
            heap_free(context_ptr);
            return Err(registry_error(key_handle, e));
        }
    };
    if info_bytes.len() != RXACT_INFO_SIZE
        || u32::from_le_bytes(info_bytes[0..4].try_into().unwrap()) != RXACT_REVISION
    {
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(STATUS_UNKNOWN_REVISION);
    }

    // Check for an uncommitted 'Log' value left in the guest RXACT subkey.
    let log_value = match advapi32::registry_value_info(key_handle, Some("Log"), 0) {
        Ok(v) => v,
        Err(ERROR_FILE_NOT_FOUND) => {
            if let Err(err) = write(out_context.cast(), &(context_ptr as usize).to_le_bytes()) {
                handles::close(key_handle);
                heap_free(context_ptr);
                return Err(err);
            }
            return Ok(STATUS_SUCCESS);
        }
        Err(e) => {
            handles::close(key_handle);
            heap_free(context_ptr);
            return Err(registry_error(key_handle, e));
        }
    };

    if commit == 0 {
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(STATUS_RXACT_COMMIT_NECESSARY);
    }

    let (_, log_ty, log_bytes) = log_value;
    if log_ty != REG_BINARY {
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    let actions = match parse_log_actions(&log_bytes) {
        Ok(a) => a,
        Err(err) => {
            handles::close(key_handle);
            heap_free(context_ptr);
            return Err(err);
        }
    };

    // Crash-log replay MUST ignore recorded handles (CanUseHandles = FALSE) and
    // resolve targets strictly by KeyName relative to RootDirectory.
    if let Err(err) = advapi32::registry_native_rxact_commit(root_directory, false, &actions) {
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(map_commit_error(err));
    }

    let _ = delete_reg_value(key_handle, "Log");
    if let Err(err) = write(out_context.cast(), &(context_ptr as usize).to_le_bytes()) {
        handles::close(key_handle);
        heap_free(context_ptr);
        return Err(err);
    }
    Ok(STATUS_RXACT_COMMITTED)
}

unsafe fn start_rxact(context: *mut c_void) -> Result<NTSTATUS, NTSTATUS> {
    let mut ctx = read_context(context)?;
    if !ctx.data.is_null() {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    advapi32::registry_native_access(ctx.root_directory, 0)
        .map_err(|e| registry_error(ctx.root_directory, e))?;
    advapi32::registry_native_access(ctx.key_handle, 0)
        .map_err(|e| registry_error(ctx.key_handle, e))?;

    let buf = heap_alloc_zeroed(RXACT_DEFAULT_BUFFER_SIZE)?;
    let hdr = RxactDataHeader {
        action_count: 0,
        buffer_size: RXACT_DEFAULT_BUFFER_SIZE as u32,
        current_size: RXACT_DATA_SIZE as u32,
    };
    if let Err(err) = write_data_header(buf, &hdr) {
        heap_free(buf);
        return Err(err);
    }
    ctx.data = buf;
    if let Err(err) = write_context(context, &ctx) {
        heap_free(buf);
        return Err(err);
    }
    Ok(STATUS_SUCCESS)
}

unsafe fn abort_rxact(context: *mut c_void) -> Result<NTSTATUS, NTSTATUS> {
    let mut ctx = read_context(context)?;
    if ctx.data.is_null() {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    let old_data = ctx.data;
    ctx.can_use_handles = 1;
    ctx.data = null_mut();
    write_context(context, &ctx)?;
    heap_free(old_data);
    Ok(STATUS_SUCCESS)
}

unsafe fn add_attribute_action(
    context: *mut c_void,
    action_type: u32,
    key_name: *const UNICODE_STRING,
    key_handle: HANDLE,
    value_name: Option<*const UNICODE_STRING>,
    value_type: u32,
    value_data: *const c_void,
    value_data_size: u32,
) -> Result<NTSTATUS, NTSTATUS> {
    if action_type != RXACT_DELETE_KEY && action_type != RXACT_SET_VALUE_KEY {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let mut ctx = read_context(context)?;
    if ctx.data.is_null() {
        return Err(STATUS_RXACT_INVALID_STATE);
    }

    let key_raw = read_unicode_raw(key_name, false)?;
    let val_raw = match value_name {
        Some(ptr) => {
            if ptr.is_null() {
                if action_type == RXACT_DELETE_KEY {
                    Vec::new()
                } else {
                    return Err(STATUS_INVALID_PARAMETER);
                }
            } else {
                read_unicode_raw(ptr, true)?
            }
        }
        None => Vec::new(),
    };

    let data_raw = if action_type == RXACT_SET_VALUE_KEY {
        read_value_payload(value_data, value_data_size)?
    } else {
        Vec::new()
    };

    let mut hdr = read_data_header(ctx.data)?;
    let cur_size = hdr.current_size as usize;
    let buf_size = hdr.buffer_size as usize;
    if cur_size < RXACT_DATA_SIZE || buf_size < cur_size || buf_size > RXACT_MAX_LOG_BYTES {
        return Err(STATUS_RXACT_INVALID_STATE);
    }
    if hdr.action_count >= RXACT_MAX_ACTIONS {
        return Err(STATUS_NO_MEMORY);
    }
    writable(ctx.data.cast(), buf_size)?;

    let key_aligned = align_up_4(key_raw.len()).ok_or(STATUS_NO_MEMORY)?;
    let val_aligned = align_up_4(val_raw.len()).ok_or(STATUS_NO_MEMORY)?;
    let data_aligned = if action_type == RXACT_SET_VALUE_KEY {
        align_up_4(data_raw.len()).ok_or(STATUS_NO_MEMORY)?
    } else {
        0
    };
    let action_size = RXACT_ACTION_SIZE
        .checked_add(key_aligned)
        .and_then(|n| n.checked_add(val_aligned))
        .and_then(|n| n.checked_add(data_aligned))
        .ok_or(STATUS_NO_MEMORY)?;
    let required_size = cur_size.checked_add(action_size).ok_or(STATUS_NO_MEMORY)?;
    if required_size > RXACT_MAX_LOG_BYTES {
        return Err(STATUS_NO_MEMORY);
    }

    if required_size > buf_size {
        let mut new_buf_size = buf_size.max(RXACT_DEFAULT_BUFFER_SIZE);
        while new_buf_size < required_size {
            new_buf_size = match new_buf_size.checked_mul(2) {
                Some(doubled) if doubled <= RXACT_MAX_LOG_BYTES => doubled,
                _ => RXACT_MAX_LOG_BYTES,
            };
        }
        let new_buf = heap_alloc_zeroed(new_buf_size)?;
        let mut existing = Vec::new();
        existing
            .try_reserve_exact(cur_size)
            .map_err(|_| {
                heap_free(new_buf);
                STATUS_NO_MEMORY
            })?;
        existing.resize(cur_size, 0);
        if let Err(err) = memory::read_guest_io_bytes(ctx.data.cast(), &mut existing)
            .map_err(|_| STATUS_ACCESS_VIOLATION)
            .and_then(|()| write(new_buf.cast(), &existing))
        {
            heap_free(new_buf);
            return Err(err);
        }
        hdr.buffer_size = new_buf_size as u32;
        if let Err(err) = write_data_header(new_buf, &hdr) {
            heap_free(new_buf);
            return Err(err);
        }
        let old_buf = ctx.data;
        ctx.data = new_buf;
        if let Err(err) = write_context(context, &ctx) {
            heap_free(new_buf);
            return Err(err);
        }
        heap_free(old_buf);
    }

    let key_off = cur_size + RXACT_ACTION_SIZE;
    let val_off = key_off + key_aligned;
    let data_off = val_off + val_aligned;

    let mut rec = [0u8; RXACT_ACTION_SIZE];
    rec[0..4].copy_from_slice(&(action_size as u32).to_le_bytes());
    rec[4..8].copy_from_slice(&action_type.to_le_bytes());
    // KeyName UNICODE_STRING (Length, MaximumLength, pad, Buffer=offset)
    rec[8..10].copy_from_slice(&(key_raw.len() as u16).to_le_bytes());
    rec[10..12].copy_from_slice(&(key_raw.len() as u16).to_le_bytes());
    rec[16..24].copy_from_slice(&(key_off as u64).to_le_bytes());
    // ValueName UNICODE_STRING (Length, MaximumLength, pad, Buffer=offset)
    rec[24..26].copy_from_slice(&(val_raw.len() as u16).to_le_bytes());
    rec[26..28].copy_from_slice(&(val_raw.len() as u16).to_le_bytes());
    rec[32..40].copy_from_slice(&(val_off as u64).to_le_bytes());
    // KeyHandle
    rec[40..48].copy_from_slice(&(key_handle as usize as u64).to_le_bytes());
    if action_type == RXACT_SET_VALUE_KEY {
        rec[48..52].copy_from_slice(&value_type.to_le_bytes());
        rec[52..56].copy_from_slice(&(data_raw.len() as u32).to_le_bytes());
        rec[56..64].copy_from_slice(&(data_off as u64).to_le_bytes());
    }

    let base = ctx.data.cast::<u8>();
    let zeros = [0u8; 4];
    write(base.add(cur_size), &rec)?;
    if !key_raw.is_empty() {
        write(base.add(key_off), &key_raw)?;
    }
    let key_pad = key_aligned - key_raw.len();
    if key_pad != 0 {
        write(base.add(key_off + key_raw.len()), &zeros[..key_pad])?;
    }
    if !val_raw.is_empty() {
        write(base.add(val_off), &val_raw)?;
    }
    let val_pad = val_aligned - val_raw.len();
    if val_pad != 0 {
        write(base.add(val_off + val_raw.len()), &zeros[..val_pad])?;
    }
    if action_type == RXACT_SET_VALUE_KEY {
        if !data_raw.is_empty() {
            write(base.add(data_off), &data_raw)?;
        }
        let data_pad = data_aligned - data_raw.len();
        if data_pad != 0 {
            write(base.add(data_off + data_raw.len()), &zeros[..data_pad])?;
        }
    }

    hdr.current_size = required_size as u32;
    hdr.action_count += 1;
    write_data_header(ctx.data, &hdr)?;
    Ok(STATUS_SUCCESS)
}

unsafe fn apply_rxact(context: *mut c_void, flush: bool) -> Result<NTSTATUS, NTSTATUS> {
    let mut ctx = read_context(context)?;
    if ctx.data.is_null() {
        return Err(STATUS_RXACT_INVALID_STATE);
    }

    let raw_log = snapshot_log_buffer(ctx.data)?;
    let actions = parse_log_actions(&raw_log)?;

    if flush {
        set_reg_value(ctx.key_handle, "Log", REG_BINARY, &raw_log)?;
        let flush_status = NtFlushKey(ctx.key_handle);
        if flush_status != STATUS_SUCCESS {
            let _ = delete_reg_value(ctx.key_handle, "Log");
            return Err(flush_status);
        }
    }

    if let Err(err) = advapi32::registry_native_rxact_commit(
        ctx.root_directory,
        ctx.can_use_handles != 0,
        &actions,
    ) {
        if flush {
            let _ = delete_reg_value(ctx.key_handle, "Log");
        }
        return Err(map_commit_error(err));
    }

    if flush {
        let _ = delete_reg_value(ctx.key_handle, "Log");
    }

    let old_data = ctx.data;
    ctx.can_use_handles = 1;
    ctx.data = null_mut();
    write_context(context, &ctx)?;
    heap_free(old_data);
    Ok(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn RtlInitializeRXact(
    root_directory: HANDLE,
    commit: u8,
    out_context: *mut *mut c_void,
) -> NTSTATUS {
    status(initialize_rxact(root_directory, commit, out_context))
}

pub unsafe extern "win64" fn RtlStartRXact(context: *mut c_void) -> NTSTATUS {
    status(start_rxact(context))
}

pub unsafe extern "win64" fn RtlAbortRXact(context: *mut c_void) -> NTSTATUS {
    status(abort_rxact(context))
}

pub unsafe extern "win64" fn RtlAddAttributeActionToRXact(
    context: *mut c_void,
    action_type: u32,
    key_name: *const UNICODE_STRING,
    key_handle: HANDLE,
    value_name: *const UNICODE_STRING,
    value_type: u32,
    value_data: *const c_void,
    value_data_size: u32,
) -> NTSTATUS {
    status(add_attribute_action(
        context,
        action_type,
        key_name,
        key_handle,
        Some(value_name),
        value_type,
        value_data,
        value_data_size,
    ))
}

pub unsafe extern "win64" fn RtlAddActionToRXact(
    context: *mut c_void,
    action_type: u32,
    key_name: *const UNICODE_STRING,
    value_type: u32,
    value_data: *const c_void,
    value_data_size: u32,
) -> NTSTATUS {
    status(add_attribute_action(
        context,
        action_type,
        key_name,
        INVALID_HANDLE_VALUE,
        None,
        value_type,
        value_data,
        value_data_size,
    ))
}

pub unsafe extern "win64" fn RtlApplyRXactNoFlush(context: *mut c_void) -> NTSTATUS {
    status(apply_rxact(context, false))
}

pub unsafe extern "win64" fn RtlApplyRXact(context: *mut c_void) -> NTSTATUS {
    status(apply_rxact(context, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{
        NtClose, NtCreateKey, NtOpenKeyEx, STATUS_ACCESS_DENIED, STATUS_OBJECT_PATH_NOT_FOUND,
        STATUS_OBJECT_TYPE_MISMATCH,
    };
    use std::ptr::null;

    const STATUS_KEY_DELETED: NTSTATUS = 0xC000_017Cu32 as i32;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const KEY_QUERY_VALUE: u32 = 0x0000_0001;
    const REG_DWORD: u32 = 4;
    const REG_OPTION_VOLATILE: u32 = 1;

    struct TestRoot {
        user: HANDLE,
        root: HANDLE,
        leaf: Vec<u16>,
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            unsafe {
                let _ = advapi32::RegDeleteTreeW(self.user, self.leaf.as_ptr());
                let _ = NtClose(self.root);
                let _ = NtClose(self.user);
            }
        }
    }

    struct OwnedContext(*mut c_void);

    impl Drop for OwnedContext {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() {
                    if let Ok(ctx) = read_context(self.0) {
                        if !ctx.data.is_null() {
                            heap_free(ctx.data);
                        }
                        if !ctx.key_handle.is_null() {
                            let _ = NtClose(ctx.key_handle);
                        }
                    }
                    heap_free(self.0);
                }
            }
        }
    }

    unsafe fn make_oa(root: HANDLE, name: &UNICODE_STRING) -> [u8; 48] {
        let mut oa = [0u8; 48];
        oa.as_mut_ptr().cast::<u32>().write_unaligned(48);
        oa.as_mut_ptr()
            .add(8)
            .cast::<HANDLE>()
            .write_unaligned(root);
        oa.as_mut_ptr()
            .add(16)
            .cast::<*const UNICODE_STRING>()
            .write_unaligned(name);
        oa.as_mut_ptr().add(24).cast::<u32>().write_unaligned(0x40);
        oa
    }

    unsafe fn make_unicode(text: &str) -> (Vec<u16>, UNICODE_STRING) {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let bytes = (units.len() * 2) as u16;
        let us = UNICODE_STRING {
            len: bytes,
            max: bytes,
            buf: if units.is_empty() {
                null_mut()
            } else {
                units.as_mut_ptr()
            },
        };
        (units, us)
    }

    unsafe fn make_test_root(name: &str, access: u32, options: u32) -> TestRoot {
        let mut user = null_mut();
        assert_eq!(advapi32::RegOpenCurrentUser(KEY_ALL_ACCESS, &mut user), 0);
        let leaf = strings::to_wide_z(name);
        let _ = advapi32::RegDeleteTreeW(user, leaf.as_ptr());
        let (_u, us) = make_unicode(name);
        let oa = make_oa(user, &us);
        let mut root = null_mut();
        let mut disp = 0;
        assert_eq!(
            NtCreateKey(&mut root, access, oa.as_ptr().cast(), 0, null(), options, &mut disp),
            STATUS_SUCCESS
        );
        TestRoot { user, root, leaf }
    }

    unsafe fn open_subkey(root: HANDLE, sub: &str, access: u32) -> Result<HANDLE, NTSTATUS> {
        let (_u, us) = make_unicode(sub);
        let oa = make_oa(root, &us);
        let mut out = null_mut();
        let st = NtOpenKeyEx(&mut out, access, oa.as_ptr().cast(), 0);
        if st == STATUS_SUCCESS {
            Ok(out)
        } else {
            Err(st)
        }
    }

    #[test]
    fn initialize_create_reopen_and_revision_validation() {
        unsafe {
            let tr = make_test_root("PortFactoryRxactInitTestV1", KEY_ALL_ACCESS, 0);

            // Null out_context and bad root handles fail cleanly.
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            let mut ctx_ptr = 1usize as *mut c_void;
            assert_eq!(
                RtlInitializeRXact(null_mut(), 0, &mut ctx_ptr),
                STATUS_INVALID_HANDLE
            );
            assert!(ctx_ptr.is_null());

            // Non-registry handle fails with STATUS_OBJECT_TYPE_MISMATCH.
            let ev = handles::insert(std::sync::Arc::new(handles::Event::new(false, false, None)));
            assert_eq!(
                RtlInitializeRXact(ev, 0, &mut ctx_ptr),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            handles::close(ev);

            // First initialization creates RXACT subkey with revision 1 and returns STATUS_RXACT_STATE_CREATED.
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut ctx_ptr),
                STATUS_RXACT_STATE_CREATED
            );
            let ctx1 = OwnedContext(ctx_ptr);
            let parsed = read_context(ctx1.0).unwrap();
            assert_eq!(parsed.root_directory, tr.root);
            assert!(!parsed.key_handle.is_null());
            assert_eq!(parsed.can_use_handles, 1);
            assert!(parsed.data.is_null());

            // Verify RXACT default value is 12-byte REG_NONE with Revision=1.
            let (_, ty, info) = advapi32::registry_value_info(parsed.key_handle, Some(""), 0).unwrap();
            assert_eq!(ty, REG_NONE);
            assert_eq!(info, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

            // Second initialization opens existing RXACT key and returns STATUS_SUCCESS.
            let mut ctx_ptr2 = null_mut();
            assert_eq!(RtlInitializeRXact(tr.root, 0, &mut ctx_ptr2), STATUS_SUCCESS);
            let _ctx2 = OwnedContext(ctx_ptr2);

            // Corrupt revision -> STATUS_UNKNOWN_REVISION.
            let bad_rev = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            set_reg_value(parsed.key_handle, "", REG_NONE, &bad_rev).unwrap();
            let mut ctx_ptr3 = 1usize as *mut c_void;
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut ctx_ptr3),
                STATUS_UNKNOWN_REVISION
            );
            assert!(ctx_ptr3.is_null());

            // Volatile root key refuses non-volatile RXACT subkey.
            let vroot = make_test_root(
                "PortFactoryRxactVolatileV1",
                KEY_ALL_ACCESS,
                REG_OPTION_VOLATILE,
            );
            let mut vctx = null_mut();
            assert_eq!(
                RtlInitializeRXact(vroot.root, 0, &mut vctx),
                0xC000_0181u32 as i32
            );
        }
    }

    #[test]
    fn start_add_apply_flush_noflush_and_abort_effects() {
        unsafe {
            let tr = make_test_root("PortFactoryRxactBasicTestV1", KEY_ALL_ACCESS, 0);
            let mut ctx_ptr = null_mut();
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut ctx_ptr),
                STATUS_RXACT_STATE_CREATED
            );
            let ctx = OwnedContext(ctx_ptr);

            // Operations before Start fail with STATUS_RXACT_INVALID_STATE.
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_RXACT_INVALID_STATE);
            assert_eq!(RtlApplyRXact(ctx.0), STATUS_RXACT_INVALID_STATE);
            assert_eq!(RtlApplyRXactNoFlush(ctx.0), STATUS_RXACT_INVALID_STATE);
            let (_k0, k0) = make_unicode("SubA");
            let d0 = 0x1122_3344u32.to_le_bytes();
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &k0, REG_DWORD, d0.as_ptr().cast(), 4),
                STATUS_RXACT_INVALID_STATE
            );

            // Start transaction; double Start fails.
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(RtlStartRXact(ctx.0), STATUS_RXACT_INVALID_STATE);

            // Queue creation of SubA default value, then abort -> SubA must NOT exist.
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &k0, REG_DWORD, d0.as_ptr().cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);
            assert!(open_subkey(tr.root, "SubA", KEY_QUERY_VALUE).is_err());

            // Start again, create SubA + SubA\Child + named value via RtlApplyRXact.
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &k0, REG_DWORD, d0.as_ptr().cast(), 4),
                STATUS_SUCCESS
            );
            let (_kc, kc) = make_unicode(r"SubA\Child");
            let (_vn, vn) = make_unicode("Attr");
            let payload = b"hello-rxact";
            assert_eq!(
                RtlAddAttributeActionToRXact(
                    ctx.0,
                    RXACT_SET_VALUE_KEY,
                    &kc,
                    INVALID_HANDLE_VALUE,
                    &vn,
                    REG_BINARY,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                ),
                STATUS_SUCCESS
            );
            // Not visible until apply.
            assert!(open_subkey(tr.root, "SubA", KEY_QUERY_VALUE).is_err());

            assert_eq!(RtlApplyRXact(ctx.0), STATUS_SUCCESS);

            // Verify guest registry effects and cleanup of 'Log'.
            let parsed = read_context(ctx.0).unwrap();
            assert!(parsed.data.is_null());
            assert!(advapi32::registry_value_info(parsed.key_handle, Some("Log"), 0).is_err());

            let ha = open_subkey(tr.root, "SubA", KEY_QUERY_VALUE).unwrap();
            let (_, ty_a, val_a) = advapi32::registry_value_info(ha, Some(""), 0).unwrap();
            assert_eq!(ty_a, REG_DWORD);
            assert_eq!(val_a, d0);
            let _ = NtClose(ha);

            let hc = open_subkey(tr.root, r"SubA\Child", KEY_QUERY_VALUE).unwrap();
            let (_, ty_c, val_c) = advapi32::registry_value_info(hc, Some("Attr"), 0).unwrap();
            assert_eq!(ty_c, REG_BINARY);
            assert_eq!(val_c, payload);
            let _ = NtClose(hc);

            // Delete Child then SubA in one RtlApplyRXactNoFlush transaction, plus idempotent missing delete.
            let (_km, km) = make_unicode("DoesNotExist");
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_DELETE_KEY, &kc, 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_DELETE_KEY, &k0, 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_DELETE_KEY, &km, 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXactNoFlush(ctx.0), STATUS_SUCCESS);
            assert!(open_subkey(tr.root, "SubA", KEY_QUERY_VALUE).is_err());
        }
    }

    #[test]
    fn handle_actions_and_atomic_rollback_on_failure() {
        unsafe {
            let tr = make_test_root("PortFactoryRxactAtomicTestV1", KEY_ALL_ACCESS, 0);
            let mut ctx_ptr = null_mut();
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut ctx_ptr),
                STATUS_RXACT_STATE_CREATED
            );
            let ctx = OwnedContext(ctx_ptr);

            // Pre-create Parent\Child so Parent is non-empty and cannot be deleted.
            let (_kp, kp) = make_unicode("Parent");
            let (_kpc, kpc) = make_unicode(r"Parent\Child");
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &kp, REG_NONE, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &kpc, REG_NONE, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXactNoFlush(ctx.0), STATUS_SUCCESS);

            // Open read-only handle to Parent and test handle access rejection.
            let ro = open_subkey(tr.root, "Parent", KEY_QUERY_VALUE).unwrap();
            let (_vn, vn) = make_unicode("Denied");
            let val = 7u32.to_le_bytes();
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddAttributeActionToRXact(
                    ctx.0,
                    RXACT_SET_VALUE_KEY,
                    &kp,
                    ro,
                    &vn,
                    REG_DWORD,
                    val.as_ptr().cast(),
                    4,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXact(ctx.0), STATUS_ACCESS_DENIED);
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);
            let _ = NtClose(ro);

            // Multi-action transaction: Action 1 creates ShouldNotExist; Action 2 tries to delete non-empty Parent.
            // Must fail with STATUS_CANNOT_DELETE and atomically leave ShouldNotExist absent.
            let (_ks, ks) = make_unicode("ShouldNotExist");
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &ks, REG_DWORD, val.as_ptr().cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_DELETE_KEY, &kp, 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXact(ctx.0), STATUS_CANNOT_DELETE);
            assert!(open_subkey(tr.root, "ShouldNotExist", KEY_QUERY_VALUE).is_err());
            // Context remains active and can be aborted cleanly after failure.
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);

            // Missing intermediate parent fails atomically with STATUS_OBJECT_PATH_NOT_FOUND.
            let (_kmiss, kmiss) = make_unicode(r"NoSuchParent\Leaf");
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &ks, REG_DWORD, val.as_ptr().cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddActionToRXact(ctx.0, RXACT_SET_VALUE_KEY, &kmiss, REG_DWORD, val.as_ptr().cast(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXactNoFlush(ctx.0), STATUS_OBJECT_PATH_NOT_FOUND);
            assert!(open_subkey(tr.root, "ShouldNotExist", KEY_QUERY_VALUE).is_err());
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);

            // Handle-based delete retires key; subsequent use in same batch fails with STATUS_KEY_DELETED.
            let hchild = advapi32::registry_native_key(tr.root, r"Parent\Child", DELETE, false, None)
                .unwrap()
                .0;
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddAttributeActionToRXact(ctx.0, RXACT_DELETE_KEY, &kpc, hchild, null(), 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddAttributeActionToRXact(ctx.0, RXACT_DELETE_KEY, &kpc, hchild, null(), 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXactNoFlush(ctx.0), STATUS_KEY_DELETED);
            // Because atomic, Child still exists!
            let still = open_subkey(tr.root, r"Parent\Child", KEY_QUERY_VALUE).unwrap();
            let _ = NtClose(still);
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);

            // Positive handle-based SetValue on Parent + handle-based DeleteKey on Parent\Child.
            let hp_rw = advapi32::registry_native_key(tr.root, "Parent", KEY_ALL_ACCESS, false, None)
                .unwrap()
                .0;
            let (_vh, vh) = make_unicode("ByHandle");
            let hval = 0xCAFE_BABEu32.to_le_bytes();
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddAttributeActionToRXact(
                    ctx.0,
                    RXACT_SET_VALUE_KEY,
                    &kp,
                    hp_rw,
                    &vh,
                    REG_DWORD,
                    hval.as_ptr().cast(),
                    4,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlAddAttributeActionToRXact(ctx.0, RXACT_DELETE_KEY, &kpc, hchild, null(), 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlApplyRXact(ctx.0), STATUS_SUCCESS);
            let (_, ty_h, got_h) = advapi32::registry_value_info(hp_rw, Some("ByHandle"), 0).unwrap();
            assert_eq!(ty_h, REG_DWORD);
            assert_eq!(got_h, hval);
            assert!(open_subkey(tr.root, r"Parent\Child", KEY_QUERY_VALUE).is_err());
            let _ = NtClose(hp_rw);
            let _ = NtClose(hchild);
        }
    }

    #[test]
    fn pending_log_recovery_and_buffer_growth_and_unaligned_inputs() {
        unsafe {
            let tr = make_test_root("PortFactoryRxactRecoveryTestV1", KEY_ALL_ACCESS, 0);
            let mut ctx_ptr = null_mut();
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut ctx_ptr),
                STATUS_RXACT_STATE_CREATED
            );
            let ctx = OwnedContext(ctx_ptr);

            // Stage a transaction with a large payload (> 16 KiB to exercise buffer doubling)
            // and a deliberately stale/bogus KeyHandle to verify crash replay ignores handles.
            assert_eq!(RtlStartRXact(ctx.0), STATUS_SUCCESS);
            let (_kr, kr) = make_unicode("RecoveredKey");
            let (_vr, vr) = make_unicode("BigBlob");
            let big = vec![0x5Au8; 24_576];
            let bogus_handle = 0x0000_DEADusize as HANDLE;
            assert_eq!(
                RtlAddAttributeActionToRXact(
                    ctx.0,
                    RXACT_SET_VALUE_KEY,
                    &kr,
                    bogus_handle,
                    &vr,
                    REG_BINARY,
                    big.as_ptr().cast(),
                    big.len() as u32,
                ),
                STATUS_SUCCESS
            );

            // Snapshot serialized RXACT_DATA and persist it as RXACT\Log to simulate interrupted apply.
            let parsed = read_context(ctx.0).unwrap();
            let hdr = read_data_header(parsed.data).unwrap();
            assert!(hdr.buffer_size as usize >= 32_768);
            assert_eq!(hdr.action_count, 1);
            let raw_log = snapshot_log_buffer(parsed.data).unwrap();
            set_reg_value(parsed.key_handle, "Log", REG_BINARY, &raw_log).unwrap();
            assert_eq!(RtlAbortRXact(ctx.0), STATUS_SUCCESS);
            assert!(open_subkey(tr.root, "RecoveredKey", KEY_QUERY_VALUE).is_err());

            // Commit=FALSE reports STATUS_RXACT_COMMIT_NECESSARY and leaves OutContext NULL.
            let mut probe = 1usize as *mut c_void;
            assert_eq!(
                RtlInitializeRXact(tr.root, 0, &mut probe),
                STATUS_RXACT_COMMIT_NECESSARY
            );
            assert!(probe.is_null());

            // Commit=TRUE replays log by name (ignoring bogus_handle), removes Log, returns STATUS_RXACT_COMMITTED.
            let mut rec_ptr = null_mut();
            assert_eq!(
                RtlInitializeRXact(tr.root, 1, &mut rec_ptr),
                STATUS_RXACT_COMMITTED
            );
            let _rec = OwnedContext(rec_ptr);
            assert!(advapi32::registry_value_info(parsed.key_handle, Some("Log"), 0).is_err());

            let hr = open_subkey(tr.root, "RecoveredKey", KEY_QUERY_VALUE).unwrap();
            let (_, ty, got) = advapi32::registry_value_info(hr, Some("BigBlob"), 0).unwrap();
            assert_eq!(ty, REG_BINARY);
            assert_eq!(got, big);
            let _ = NtClose(hr);

            // Corrupt Log rejected with STATUS_RXACT_INVALID_STATE.
            set_reg_value(parsed.key_handle, "Log", REG_BINARY, &[1, 0, 0, 0]).unwrap();
            let mut bad_ptr = 1usize as *mut c_void;
            assert_eq!(
                RtlInitializeRXact(tr.root, 1, &mut bad_ptr),
                STATUS_RXACT_INVALID_STATE
            );
            assert!(bad_ptr.is_null());
            let _ = delete_reg_value(parsed.key_handle, "Log");

            // Unaligned OutContext + unaligned UNICODE_STRING + invalid action_type checks.
            let mut unaligned_out = [0u8; 16];
            let odd_out = unaligned_out.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(RtlInitializeRXact(tr.root, 0, odd_out), STATUS_SUCCESS);
            let uctx = OwnedContext(odd_out.read_unaligned());
            assert_eq!(RtlStartRXact(uctx.0), STATUS_SUCCESS);
            assert_eq!(
                RtlAddActionToRXact(uctx.0, 99, &kr, REG_DWORD, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlAddActionToRXact(uctx.0, RXACT_SET_VALUE_KEY, &kr, REG_DWORD, null(), 4),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlAbortRXact(uctx.0), STATUS_SUCCESS);
        }
    }
}
