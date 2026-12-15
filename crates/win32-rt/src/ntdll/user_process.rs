//! Native guest user-process creation, enumeration, and suspend/resume.
//!
//! ABI, access-right mappings, and status semantics verified against pinned
//! Wine 12.0-rc2 `include/{winternl,winnt}.h`, `dlls/ntdll/{process,unix/process}.c`,
//! `server/{process,thread,handle}.c`, and `dlls/ntdll/tests/{thread,om,exception}.c`.
//! Copyright 1996-1998 Marcus Meissner, 1996, 1998, 2002 Alexandre Julliard,
//! and Wine contributors. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Strictly operates on guest-owned handles (`ProcessObj` and `ChildProcessObj`).
//! Never enumerates or controls host processes. Enforces per-handle access grants
//! and fails closed on unsupported creation flags, attributes, or self-suspension.

#[path = "user_process/layout.rs"]
mod layout;

use super::{
    registry::{read, writable, write},
    user_security::ntstatus,
    RtlNormalizeProcessParams, OBJ_INHERIT, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NOT_A_DIRECTORY, STATUS_NOT_SUPPORTED, STATUS_NO_MORE_ENTRIES,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_PRIVILEGE_NOT_HELD, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::kernel32::{
    memory,
    process::{self, child, ChildProcessObj, ProcessObj},
};
use crate::types::{err, FALSE, HANDLE, NTSTATUS};
use crate::{advapi32, handles, path, process as pr, teb, thread};
use layout::{
    decode_utf16_guest, inspect_pe_image, nt_image_path_to_win32, parse_object_attributes,
    parse_process_parameters, read_unicode_string, write_client_id, write_create_info_success,
    write_image_info, write_rtl_process_info, CLIENT_ID_SIZE, OBJ_CASE_INSENSITIVE,
    PS_ATTRIBUTE_SIZE, PS_CREATE_INFO_SIZE, PS_CREATE_INITIAL_STATE,
    RTL_USER_PROCESS_INFORMATION_SIZE, SECTION_IMAGE_INFORMATION_SIZE,
};
use pe_image::consts::IMAGE_FILE_MACHINE_AMD64;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const STATUS_BAD_TOKEN_TYPE: NTSTATUS = 0xC000_00A8u32 as i32;

// Standard & generic access masks (winnt.h).
const STANDARD_RIGHTS_READ: u32 = 0x0002_0000;
const STANDARD_RIGHTS_WRITE: u32 = 0x0002_0000;
const STANDARD_RIGHTS_EXECUTE: u32 = 0x0002_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;

// Process access rights (winnt.h).
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_CREATE_THREAD: u32 = 0x0002;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_DUP_HANDLE: u32 = 0x0040;
const PROCESS_CREATE_PROCESS: u32 = 0x0080;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_SET_INFORMATION: u32 = 0x0200;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_SET_LIMITED_INFORMATION: u32 = 0x2000;
const PROCESS_ALL_ACCESS: u32 = 0x001F_FFFF;

// Thread access rights (winnt.h).
const THREAD_TERMINATE: u32 = 0x0001;
const THREAD_SUSPEND_RESUME: u32 = 0x0002;
const THREAD_ALERT: u32 = 0x0004;
const THREAD_GET_CONTEXT: u32 = 0x0008;
const THREAD_SET_CONTEXT: u32 = 0x0010;
const THREAD_SET_INFORMATION: u32 = 0x0020;
const THREAD_QUERY_INFORMATION: u32 = 0x0040;
const THREAD_SET_THREAD_TOKEN: u32 = 0x0080;
const THREAD_IMPERSONATE: u32 = 0x0100;
const THREAD_DIRECT_IMPERSONATION: u32 = 0x0200;
const THREAD_SET_LIMITED_INFORMATION: u32 = 0x0400;
const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;
const THREAD_ALL_ACCESS: u32 = 0x001F_FFFF;

// Process & thread creation flags (winternl.h).
const PROCESS_CREATE_FLAGS_BREAKAWAY: u32 = 0x0000_0001;
const PROCESS_CREATE_FLAGS_NO_DEBUG_INHERIT: u32 = 0x0000_0002;
const PROCESS_CREATE_FLAGS_INHERIT_HANDLES: u32 = 0x0000_0004;
const PROCESS_CREATE_FLAGS_SUSPENDED: u32 = 0x0000_0200;
const PROCESS_CREATE_FLAGS_SUPPORTED: u32 = PROCESS_CREATE_FLAGS_BREAKAWAY
    | PROCESS_CREATE_FLAGS_NO_DEBUG_INHERIT
    | PROCESS_CREATE_FLAGS_INHERIT_HANDLES
    | PROCESS_CREATE_FLAGS_SUSPENDED;
const PROCESS_CREATE_FLAGS_KNOWN: u32 = 0x0000_07FF;

const THREAD_CREATE_FLAGS_CREATE_SUSPENDED: u32 = 0x0000_0001;
const THREAD_CREATE_FLAGS_HIDE_FROM_DEBUGGER: u32 = 0x0000_0004;
const THREAD_CREATE_FLAGS_KNOWN: u32 = 0x0000_00F7;

// PS_ATTRIBUTE_* identifiers (winternl.h).
const PS_ATTRIBUTE_NUM_MASK: usize = 0x0000_FFFF;
const PS_ATTRIBUTE_MAX: usize = 33;
const PS_ATTRIBUTE_PARENT_PROCESS: usize = 0x0006_0000;
const PS_ATTRIBUTE_DEBUG_PORT: usize = 0x0006_0001;
const PS_ATTRIBUTE_TOKEN: usize = 0x0006_0002;
const PS_ATTRIBUTE_CLIENT_ID: usize = 0x0001_0003;
const PS_ATTRIBUTE_TEB_ADDRESS: usize = 0x0001_0004;
const PS_ATTRIBUTE_IMAGE_NAME: usize = 0x0002_0005;
const PS_ATTRIBUTE_IMAGE_INFO: usize = 0x0000_0006;
const PS_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_000B;
const PS_ATTRIBUTE_JOB_LIST: usize = 0x0002_0013;
const PS_ATTRIBUTE_MACHINE_TYPE: usize = 0x0006_001C;

const MAX_ATTRIBUTE_LIST_BYTES: usize = 64 * 1024;
const MAX_HANDLE_LIST_BYTES: usize = 4096;

// Per-handle granted access mask table. Handles in `crate::handles` are
// monotonically allocated and never reused, so entries are safe to key by
// raw handle value after liveness verification and pruned on insertion.
static HANDLE_GRANTS: LazyLock<Mutex<HashMap<usize, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn preserve_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = teb::last_error();
    let result = f();
    teb::set_last_error(saved);
    result
}

/// Record the exact granted access mask for a newly opened process/thread handle.
pub(crate) fn record_handle_access(handle: HANDLE, access: u32) {
    if handle.is_null() || handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return;
    }
    let mut table = thread::defer_lock(&HANDLE_GRANTS);
    if table.len() >= 128 {
        table.retain(|&raw, _| handles::get(raw as HANDLE).is_some());
    }
    table.insert(handle as usize, access);
}

fn remove_handle_access(handle: HANDLE) {
    if !handle.is_null() {
        thread::defer_lock(&HANDLE_GRANTS).remove(&(handle as usize));
    }
}

/// Look up an explicitly recorded access grant for a live handle (for `NtQueryObject`).
pub(super) fn granted_access_for_handle(handle: HANDLE) -> Option<u32> {
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return Some(PROCESS_ALL_ACCESS);
    }
    handles::get(handle)?;
    thread::defer_lock(&HANDLE_GRANTS)
        .get(&(handle as usize))
        .copied()
}

pub(super) unsafe fn unnamed_handle_flags(attrs: *const c_void) -> Result<u32, NTSTATUS> {
    parse_object_attributes(attrs).map(|attrs| attrs.handle_flags)
}

pub(crate) fn map_process_access(desired: u32) -> Result<u32, NTSTATUS> {
    if desired & ACCESS_SYSTEM_SECURITY != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    const VALID: u32 = GENERIC_READ
        | GENERIC_WRITE
        | GENERIC_EXECUTE
        | GENERIC_ALL
        | MAXIMUM_ALLOWED
        | PROCESS_ALL_ACCESS;
    if desired & !VALID != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    let mut mapped = desired & PROCESS_ALL_ACCESS;
    if desired & (GENERIC_ALL | MAXIMUM_ALLOWED) != 0 {
        mapped = PROCESS_ALL_ACCESS;
    } else {
        if desired & GENERIC_READ != 0 {
            mapped |= STANDARD_RIGHTS_READ | PROCESS_VM_READ | PROCESS_QUERY_INFORMATION;
        }
        if desired & GENERIC_WRITE != 0 {
            mapped |= STANDARD_RIGHTS_WRITE
                | PROCESS_SUSPEND_RESUME
                | PROCESS_SET_INFORMATION
                | PROCESS_SET_QUOTA
                | PROCESS_CREATE_PROCESS
                | PROCESS_DUP_HANDLE
                | PROCESS_VM_WRITE
                | PROCESS_VM_OPERATION
                | PROCESS_CREATE_THREAD;
        }
        if desired & GENERIC_EXECUTE != 0 {
            mapped |= STANDARD_RIGHTS_EXECUTE
                | SYNCHRONIZE
                | PROCESS_QUERY_LIMITED_INFORMATION
                | PROCESS_TERMINATE;
        }
    }
    if mapped & PROCESS_QUERY_INFORMATION != 0 {
        mapped |= PROCESS_QUERY_LIMITED_INFORMATION;
    }
    if mapped & PROCESS_SET_INFORMATION != 0 {
        mapped |= PROCESS_SET_LIMITED_INFORMATION;
    }
    if mapped & (PROCESS_VM_OPERATION | PROCESS_VM_WRITE)
        == (PROCESS_VM_OPERATION | PROCESS_VM_WRITE)
    {
        mapped |= PROCESS_QUERY_LIMITED_INFORMATION;
    }
    if mapped == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(mapped)
}

fn map_thread_access(desired: u32) -> Result<u32, NTSTATUS> {
    if desired & ACCESS_SYSTEM_SECURITY != 0 {
        return Err(STATUS_PRIVILEGE_NOT_HELD);
    }
    const VALID: u32 = GENERIC_READ
        | GENERIC_WRITE
        | GENERIC_EXECUTE
        | GENERIC_ALL
        | MAXIMUM_ALLOWED
        | THREAD_ALL_ACCESS;
    if desired & !VALID != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    let mut mapped = desired & THREAD_ALL_ACCESS;
    if desired & (GENERIC_ALL | MAXIMUM_ALLOWED) != 0 {
        mapped = THREAD_ALL_ACCESS;
    } else {
        if desired & GENERIC_READ != 0 {
            mapped |= STANDARD_RIGHTS_READ | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
        }
        if desired & GENERIC_WRITE != 0 {
            mapped |= STANDARD_RIGHTS_WRITE
                | THREAD_TERMINATE
                | THREAD_SUSPEND_RESUME
                | THREAD_ALERT
                | THREAD_SET_CONTEXT
                | THREAD_SET_INFORMATION
                | THREAD_SET_THREAD_TOKEN
                | THREAD_IMPERSONATE
                | THREAD_DIRECT_IMPERSONATION;
        }
        if desired & GENERIC_EXECUTE != 0 {
            mapped |= STANDARD_RIGHTS_EXECUTE | SYNCHRONIZE;
        }
    }
    if mapped & THREAD_QUERY_INFORMATION != 0 {
        mapped |= THREAD_QUERY_LIMITED_INFORMATION;
    }
    if mapped & THREAD_SET_INFORMATION != 0 {
        mapped |= THREAD_SET_LIMITED_INFORMATION;
    }
    if mapped == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(mapped)
}

/// Keep a restricted process or child-thread handle restricted when it
/// is duplicated. Only object types that carry these grants participate.
pub(crate) fn duplicate_grant(
    src: HANDLE, obj: &dyn handles::KObject, desired: u32, same: bool,
) -> Result<Option<u32>, crate::kernel32::threads::DuplicateError> {
    use crate::kernel32::threads::DuplicateError::AccessDenied;
    let is_thread = obj.as_any().is::<process::ChildThreadObj>();
    if !is_thread && !obj.as_any().is::<ChildProcessObj>() && !obj.as_any().is::<ProcessObj>() {
        return Ok(None);
    }
    let old = granted_access_for_handle(src).unwrap_or(PROCESS_ALL_ACCESS);
    if same || desired == MAXIMUM_ALLOWED {
        return Ok(Some(old));
    }
    let requested = if desired == 0 {
        0
    } else if is_thread {
        map_thread_access(desired).map_err(|_| AccessDenied)?
    } else {
        map_process_access(desired).map_err(|_| AccessDenied)?
    };
    if requested & !old != 0 { return Err(AccessDenied); }
    Ok(Some(requested))
}

enum ResolvedProcess {
    Current,
    Child(Arc<ChildProcessObj>),
}

fn resolve_process_handle(
    handle: HANDLE,
    required_access: u32,
) -> Result<ResolvedProcess, NTSTATUS> {
    if handle == handles::CURRENT_PROCESS {
        return Ok(ResolvedProcess::Current);
    }
    if handle == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let Some(obj) = handles::get(handle) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    let resolved = if obj.as_any().is::<ProcessObj>() {
        ResolvedProcess::Current
    } else if let Some(child_obj) = handles::get_as::<ChildProcessObj>(handle) {
        ResolvedProcess::Child(child_obj)
    } else {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    };
    if required_access != 0 {
        let granted = granted_access_for_handle(handle).unwrap_or(PROCESS_ALL_ACCESS);
        if granted & required_access != required_access {
            return Err(STATUS_ACCESS_DENIED);
        }
    }
    Ok(resolved)
}

/// Require an explicit PROCESS_SET_INFORMATION grant on real handles,
/// including handles opened to the calling process.
pub(crate) fn can_set_current_process_info(handle: HANDLE) -> Result<bool, NTSTATUS> {
    let target = resolve_process_handle(handle, 0)?;
    let grant = granted_access_for_handle(handle).ok_or(STATUS_ACCESS_DENIED)?;
    if grant & PROCESS_SET_INFORMATION == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(matches!(target, ResolvedProcess::Current))
}

unsafe fn validate_explicit_token(token: HANDLE) -> Result<(), NTSTATUS> {
    if token.is_null() {
        return Ok(());
    }
    if token == handles::CURRENT_PROCESS || token == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let mut kind = 0u32;
    let mut required = 0u32;
    let result = preserve_last_error(|| {
        if advapi32::GetTokenInformation(
            token,
            8, // TokenType
            (&mut kind as *mut u32).cast(),
            4,
            &mut required,
        ) == FALSE
        {
            Err(teb::last_error())
        } else {
            Ok(kind)
        }
    });
    match result {
        Err(err::ERROR_INVALID_HANDLE) => {
            if handles::get(token).is_some() {
                Err(STATUS_OBJECT_TYPE_MISMATCH)
            } else {
                Err(STATUS_INVALID_HANDLE)
            }
        }
        Err(code) => Err(ntstatus(code)),
        Ok(1) => {
            // Never silently substitute the current process's identity for an explicit token.
            log::warn!("NtCreateUserProcess: explicit primary token unavailable in guest child");
            Err(STATUS_PRIVILEGE_NOT_HELD)
        }
        Ok(_) => Err(STATUS_BAD_TOKEN_TYPE),
    }
}

fn validate_explicit_debug_port(debug: HANDLE) -> Result<(), NTSTATUS> {
    if debug.is_null() {
        return Ok(());
    }
    if debug == handles::CURRENT_PROCESS || debug == handles::CURRENT_THREAD {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let Some(obj) = handles::get(debug) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    if obj.type_name() != "DebugObject" {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    log::warn!("NtCreateUserProcess: debug port attachment is unsupported for guest children");
    Err(STATUS_NOT_SUPPORTED)
}

fn validate_explicit_parent(parent: HANDLE) -> Result<(), NTSTATUS> {
    if parent.is_null() {
        return Ok(());
    }
    match resolve_process_handle(parent, PROCESS_CREATE_PROCESS)? {
        ResolvedProcess::Current => Ok(()),
        ResolvedProcess::Child(_) => {
            log::warn!("NtCreateUserProcess: reparenting to another guest process is unsupported");
            Err(STATUS_NOT_SUPPORTED)
        }
    }
}

struct OutputSlot {
    ptr: *mut u8,
    ret_len: *mut usize,
}

struct ParsedAttributes {
    image_name: String,
    client_id_out: Option<OutputSlot>,
    image_info_out: Option<OutputSlot>,
    handle_list: Option<Vec<HANDLE>>,
    machine_type: Option<u16>,
    parent: HANDLE,
    debug_port: HANDLE,
    token: HANDLE,
}

unsafe fn parse_attribute_list(
    attribute_list: *const u8,
    process_flags: u32,
) -> Result<ParsedAttributes, NTSTATUS> {
    if attribute_list.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let total_len = usize::from_le_bytes(read::<8>(attribute_list)?);
    if total_len < 8
        || total_len > MAX_ATTRIBUTE_LIST_BYTES
        || (total_len - 8) % PS_ATTRIBUTE_SIZE != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let count = (total_len - 8) / PS_ATTRIBUTE_SIZE;
    let mut image_name: Option<String> = None;
    let mut client_id_out: Option<OutputSlot> = None;
    let mut image_info_out: Option<OutputSlot> = None;
    let mut handle_list: Option<Vec<HANDLE>> = None;
    let mut machine_type: Option<u16> = None;
    let mut parent: HANDLE = null_mut();
    let mut debug_port: HANDLE = null_mut();
    let mut token: HANDLE = null_mut();

    for i in 0..count {
        let entry_ptr = attribute_list.wrapping_add(8 + i * PS_ATTRIBUTE_SIZE);
        let entry = read::<PS_ATTRIBUTE_SIZE>(entry_ptr)?;
        let attr = usize::from_le_bytes(entry[0..8].try_into().unwrap());
        let size = usize::from_le_bytes(entry[8..16].try_into().unwrap());
        let value = usize::from_le_bytes(entry[16..24].try_into().unwrap());
        let ret_len = usize::from_le_bytes(entry[24..32].try_into().unwrap()) as *mut usize;

        match attr {
            PS_ATTRIBUTE_IMAGE_NAME => {
                if image_name.is_some() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                if size == 0 || (size & 1) != 0 || size > 65534 {
                    return Err(STATUS_OBJECT_NAME_INVALID);
                }
                let decoded = decode_utf16_guest(value, size, true)?;
                if decoded.is_empty() {
                    return Err(STATUS_OBJECT_NAME_INVALID);
                }
                image_name = Some(decoded);
            }
            PS_ATTRIBUTE_CLIENT_ID => {
                if size < CLIENT_ID_SIZE {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                writable(value as *mut u8, CLIENT_ID_SIZE)?;
                if !ret_len.is_null() {
                    writable(ret_len.cast(), 8)?;
                }
                client_id_out = Some(OutputSlot {
                    ptr: value as *mut u8,
                    ret_len,
                });
            }
            PS_ATTRIBUTE_IMAGE_INFO => {
                if size < SECTION_IMAGE_INFORMATION_SIZE {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                writable(value as *mut u8, SECTION_IMAGE_INFORMATION_SIZE)?;
                if !ret_len.is_null() {
                    writable(ret_len.cast(), 8)?;
                }
                image_info_out = Some(OutputSlot {
                    ptr: value as *mut u8,
                    ret_len,
                });
            }
            PS_ATTRIBUTE_PARENT_PROCESS => {
                if size != std::mem::size_of::<HANDLE>() {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                parent = value as HANDLE;
            }
            PS_ATTRIBUTE_DEBUG_PORT => {
                if size != std::mem::size_of::<HANDLE>() {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                debug_port = value as HANDLE;
            }
            PS_ATTRIBUTE_TOKEN => {
                if size != std::mem::size_of::<HANDLE>() {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                token = value as HANDLE;
            }
            PS_ATTRIBUTE_HANDLE_LIST => {
                if (process_flags & PROCESS_CREATE_FLAGS_INHERIT_HANDLES) == 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                if size == 0 || (size % 8) != 0 || size > MAX_HANDLE_LIST_BYTES || value == 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let mut raw = vec![0u8; size];
                if !memory::guest_io_accessible(value, size, false)
                    || memory::read_guest_io_bytes(value as *const u8, &mut raw).is_err()
                {
                    return Err(STATUS_ACCESS_VIOLATION);
                }
                let handles_vec = raw
                    .chunks_exact(8)
                    .map(|chunk| usize::from_le_bytes(chunk.try_into().unwrap()) as HANDLE)
                    .collect();
                handle_list = Some(handles_vec);
            }
            PS_ATTRIBUTE_MACHINE_TYPE => {
                if size != 2 && size != 8 {
                    return Err(STATUS_INFO_LENGTH_MISMATCH);
                }
                machine_type = Some(value as u16);
            }
            PS_ATTRIBUTE_TEB_ADDRESS | PS_ATTRIBUTE_JOB_LIST => {
                log::warn!("NtCreateUserProcess: unsupported PS_ATTRIBUTE {attr:#x}");
                return Err(STATUS_NOT_SUPPORTED);
            }
            _ => {
                let num = attr & PS_ATTRIBUTE_NUM_MASK;
                if num >= PS_ATTRIBUTE_MAX {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                log::warn!("NtCreateUserProcess: unhandled PS_ATTRIBUTE {attr:#x}");
                return Err(STATUS_NOT_SUPPORTED);
            }
        }
    }

    let Some(image_name) = image_name else {
        return Err(STATUS_INVALID_PARAMETER);
    };

    Ok(ParsedAttributes {
        image_name,
        client_id_out,
        image_info_out,
        handle_list,
        machine_type,
        parent,
        debug_port,
        token,
    })
}

struct CreateSpec {
    image_nt_path: String,
    process_access: u32,
    thread_access: u32,
    process_handle_flags: u32,
    thread_handle_flags: u32,
    process_flags: u32,
    thread_flags: u32,
    prohibited_characteristics: u16,
    machine_type: Option<u16>,
    parent: HANDLE,
    debug_port: HANDLE,
    token: HANDLE,
    handle_list: Option<Vec<HANDLE>>,
}

struct CreatedProcess {
    process_handle: HANDLE,
    thread_handle: HANDLE,
    pid: u32,
    tid: u32,
    image_info: layout::SectionImageInfo,
}

unsafe fn create_user_process_inner(
    spec: CreateSpec,
    params: *const u8,
) -> Result<CreatedProcess, NTSTATUS> {
    if spec.thread_flags & THREAD_CREATE_FLAGS_HIDE_FROM_DEBUGGER != 0
        || spec.thread_flags & !THREAD_CREATE_FLAGS_KNOWN != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if spec.thread_flags & !THREAD_CREATE_FLAGS_CREATE_SUSPENDED != 0 {
        log::warn!(
            "NtCreateUserProcess: unsupported thread flags {:#x}",
            spec.thread_flags
        );
        return Err(STATUS_NOT_SUPPORTED);
    }
    if spec.process_flags & !PROCESS_CREATE_FLAGS_KNOWN != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if spec.process_flags & !PROCESS_CREATE_FLAGS_SUPPORTED != 0 {
        log::warn!(
            "NtCreateUserProcess: unsupported process flags {:#x}",
            spec.process_flags
        );
        return Err(STATUS_NOT_SUPPORTED);
    }

    let proc_grant = map_process_access(spec.process_access)?;
    let thread_grant = map_thread_access(spec.thread_access)?;

    validate_explicit_parent(spec.parent)?;
    validate_explicit_debug_port(spec.debug_port)?;
    validate_explicit_token(spec.token)?;

    if let Some(machine) = spec.machine_type {
        if machine != 0 && machine != IMAGE_FILE_MACHINE_AMD64 {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }

    let parsed_params = parse_process_parameters(params)?;
    let win_raw = nt_image_path_to_win32(&spec.image_nt_path)?;
    let exe_win = path::absolute(&win_raw);
    let Some(exe_host) = path::to_host(&exe_win) else {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    };
    let image_info = inspect_pe_image(&exe_host, spec.prohibited_characteristics)?;
    if let Some(machine) = spec.machine_type {
        if machine != 0 && machine != image_info.machine {
            return Err(layout::STATUS_INVALID_IMAGE_FORMAT);
        }
    }

    let cwd_win = if let Some(ref c) = parsed_params.cwd {
        let abs = path::absolute(c);
        let Some(host_cwd) = path::to_host(&abs) else {
            return Err(STATUS_OBJECT_PATH_NOT_FOUND);
        };
        if !host_cwd.is_dir() {
            return Err(STATUS_NOT_A_DIRECTORY);
        }
        abs
    } else {
        path::cwd()
    };

    let cmdline = parsed_params
        .command_line
        .or(parsed_params.image_path)
        .unwrap_or_else(|| exe_win.clone());
    let env_vars = parsed_params.env_vars.unwrap_or_else(pr::env_vars);

    let initial_suspend_count =
        u32::from(spec.process_flags & PROCESS_CREATE_FLAGS_SUSPENDED != 0)
            + u32::from(spec.thread_flags & THREAD_CREATE_FLAGS_CREATE_SUSPENDED != 0);

    let spawned = child::spawn_native_child(child::NativeChildSpawnRequest {
        exe_host: &exe_host,
        exe_win: &exe_win,
        cmdline: &cmdline,
        cwd_win: &cwd_win,
        env_vars: &env_vars,
        inherit_handles: spec.process_flags & PROCESS_CREATE_FLAGS_INHERIT_HANDLES != 0,
        breakaway_from_job: spec.process_flags & PROCESS_CREATE_FLAGS_BREAKAWAY != 0,
        initial_suspend_count,
        use_std_handles: parsed_params.use_std_handles,
        h_stdin: parsed_params.h_stdin,
        h_stdout: parsed_params.h_stdout,
        h_stderr: parsed_params.h_stderr,
        handle_list: spec.handle_list.as_deref(),
        process_handle_flags: spec.process_handle_flags,
        thread_handle_flags: spec.thread_handle_flags,
    })?;

    record_handle_access(spawned.process_handle, proc_grant);
    record_handle_access(spawned.thread_handle, thread_grant);

    Ok(CreatedProcess {
        process_handle: spawned.process_handle,
        thread_handle: spawned.thread_handle,
        pid: spawned.pid,
        tid: spawned.tid,
        image_info,
    })
}

unsafe fn cleanup_created_handles(created: &CreatedProcess) {
    preserve_last_error(|| {
        let _ = process::TerminateProcess(created.process_handle, 1);
    });
    remove_handle_access(created.thread_handle);
    remove_handle_access(created.process_handle);
    handles::close(created.thread_handle);
    handles::close(created.process_handle);
}

pub unsafe extern "win64" fn NtSuspendProcess(process_handle: HANDLE) -> NTSTATUS {
    match resolve_process_handle(process_handle, PROCESS_SUSPEND_RESUME) {
        Err(status) => status,
        Ok(ResolvedProcess::Child(ref child_obj)) => child::suspend_child_process(child_obj),
        Ok(ResolvedProcess::Current) => {
            // Suspending all threads of the current guest process without
            // THREAD_CREATE_FLAGS_BYPASS_PROCESS_FREEZE or an external resumer
            // would permanently deadlock; fail closed instead of faking success.
            log::warn!("NtSuspendProcess(self): self-suspension of current guest is unsupported");
            STATUS_NOT_SUPPORTED
        }
    }
}

pub unsafe extern "win64" fn NtResumeProcess(process_handle: HANDLE) -> NTSTATUS {
    match resolve_process_handle(process_handle, PROCESS_SUSPEND_RESUME) {
        Err(status) => status,
        Ok(ResolvedProcess::Child(ref child_obj)) => child::resume_child_process(child_obj),
        Ok(ResolvedProcess::Current) => {
            for t in thread::all_threads() {
                if t.exit_code().is_none() {
                    let _ = t.resume_checked();
                }
            }
            STATUS_SUCCESS
        }
    }
}

pub unsafe extern "win64" fn NtGetNextProcess(
    process_handle: HANDLE,
    access: u32,
    attributes: u32,
    flags: u32,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    if let Err(status) = write(out_handle.cast(), &[0u8; 8]) {
        return status;
    }
    if flags > 1 || attributes & !OBJ_INHERIT != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let grant = match map_process_access(access) {
        Ok(g) => g,
        Err(status) => return status,
    };
    let reverse = flags == 1;
    let prev = if process_handle.is_null() {
        None
    } else {
        match resolve_process_handle(process_handle, 0) {
            Ok(p) => Some(p),
            Err(status) => return status,
        }
    };

    let children = child::snapshot_live_children();
    let next: Option<ResolvedProcess> = match (prev, reverse) {
        (None, false) => Some(ResolvedProcess::Current),
        (None, true) => children
            .last()
            .cloned()
            .map(ResolvedProcess::Child)
            .or(Some(ResolvedProcess::Current)),
        (Some(ResolvedProcess::Current), false) => {
            children.first().cloned().map(ResolvedProcess::Child)
        }
        (Some(ResolvedProcess::Current), true) => None,
        (Some(ResolvedProcess::Child(cur)), false) => children
            .into_iter()
            .find(|c| c.pid > cur.pid)
            .map(ResolvedProcess::Child),
        (Some(ResolvedProcess::Child(cur)), true) => children
            .into_iter()
            .rev()
            .find(|c| c.pid < cur.pid)
            .map(ResolvedProcess::Child)
            .or(Some(ResolvedProcess::Current)),
    };

    let Some(target) = next else {
        return STATUS_NO_MORE_ENTRIES;
    };
    let handle_flags = if attributes & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let new_handle = match target {
        ResolvedProcess::Current => {
            handles::insert_with_flags(process::current_process_object(), handle_flags)
        }
        ResolvedProcess::Child(child_obj) => handles::insert_with_flags(child_obj, handle_flags),
    };
    record_handle_access(new_handle, grant);
    if let Err(status) = write(out_handle.cast(), &(new_handle as usize).to_le_bytes()) {
        remove_handle_access(new_handle);
        handles::close(new_handle);
        return status;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtCreateUserProcess(
    process_handle: *mut HANDLE,
    thread_handle: *mut HANDLE,
    process_access: u32,
    thread_access: u32,
    process_attr: *const c_void,
    thread_attr: *const c_void,
    process_flags: u32,
    thread_flags: u32,
    params: *mut u8,
    create_info: *mut u8,
    attribute_list: *const u8,
) -> NTSTATUS {
    if writable(process_handle.cast(), 8).is_err()
        || writable(thread_handle.cast(), 8).is_err()
        || writable(create_info, PS_CREATE_INFO_SIZE).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let ci_raw = match read::<PS_CREATE_INFO_SIZE>(create_info) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let ci_size = usize::from_le_bytes(ci_raw[0..8].try_into().unwrap());
    let ci_state = u32::from_le_bytes(ci_raw[8..12].try_into().unwrap());
    if ci_size != PS_CREATE_INFO_SIZE || ci_state != PS_CREATE_INITIAL_STATE {
        return STATUS_INVALID_PARAMETER;
    }
    let init_flags = u32::from_le_bytes(ci_raw[16..20].try_into().unwrap());
    if init_flags & 0x0000_FFF0 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if init_flags & 1 != 0 {
        // WriteOutputOnExit expects SuccessState file/section/PEB output handles.
        log::warn!("NtCreateUserProcess: WriteOutputOnExit is unsupported");
        return STATUS_NOT_SUPPORTED;
    }
    let prohibited_characteristics = (init_flags >> 16) as u16;

    let proc_oa = match parse_object_attributes(process_attr) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let thread_oa = match parse_object_attributes(thread_attr) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let parsed_attrs = match parse_attribute_list(attribute_list, process_flags) {
        Ok(v) => v,
        Err(status) => return status,
    };

    let created = match create_user_process_inner(
        CreateSpec {
            image_nt_path: parsed_attrs.image_name,
            process_access,
            thread_access,
            process_handle_flags: proc_oa.handle_flags,
            thread_handle_flags: thread_oa.handle_flags,
            process_flags,
            thread_flags,
            prohibited_characteristics,
            machine_type: parsed_attrs.machine_type,
            parent: parsed_attrs.parent,
            debug_port: parsed_attrs.debug_port,
            token: parsed_attrs.token,
            handle_list: parsed_attrs.handle_list,
        },
        params.cast_const(),
    ) {
        Ok(v) => v,
        Err(status) => return status,
    };

    let publish = (|| -> Result<(), NTSTATUS> {
        write_create_info_success(create_info)?;
        if let Some(slot) = parsed_attrs.client_id_out {
            write_client_id(slot.ptr, slot.ret_len, created.pid, created.tid)?;
        }
        if let Some(slot) = parsed_attrs.image_info_out {
            write_image_info(slot.ptr, slot.ret_len, &created.image_info)?;
        }
        write(
            process_handle.cast(),
            &(created.process_handle as usize).to_le_bytes(),
        )?;
        write(
            thread_handle.cast(),
            &(created.thread_handle as usize).to_le_bytes(),
        )?;
        Ok(())
    })();

    if let Err(status) = publish {
        cleanup_created_handles(&created);
        return status;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlCreateUserProcess(
    image_path: *const UNICODE_STRING,
    attributes: u32,
    params: *mut u8,
    process_descr: *const c_void,
    thread_descr: *const c_void,
    parent: HANDLE,
    inherit: u8,
    debug_port: HANDLE,
    token: HANDLE,
    info: *mut u8,
) -> NTSTATUS {
    if writable(info, RTL_USER_PROCESS_INFORMATION_SIZE).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if attributes & !(OBJ_CASE_INSENSITIVE | OBJ_INHERIT) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let image_nt_path = match read_unicode_string(image_path, false) {
        Ok(s) => s,
        Err(status) => return status,
    };
    if params.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if RtlNormalizeProcessParams(params).is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    if !process_descr.is_null() || !thread_descr.is_null() {
        log::warn!("RtlCreateUserProcess: explicit security descriptors are unsupported");
        return STATUS_NOT_SUPPORTED;
    }

    let process_flags = if inherit != 0 {
        PROCESS_CREATE_FLAGS_INHERIT_HANDLES
    } else {
        0
    };
    let created = match create_user_process_inner(
        CreateSpec {
            image_nt_path,
            process_access: PROCESS_ALL_ACCESS,
            thread_access: THREAD_ALL_ACCESS,
            process_handle_flags: 0,
            thread_handle_flags: 0,
            process_flags,
            thread_flags: THREAD_CREATE_FLAGS_CREATE_SUSPENDED,
            prohibited_characteristics: 0,
            machine_type: None,
            parent,
            debug_port,
            token,
            handle_list: None,
        },
        params.cast_const(),
    ) {
        Ok(v) => v,
        Err(status) => return status,
    };

    if let Err(status) = write_rtl_process_info(
        info,
        created.process_handle,
        created.thread_handle,
        created.pid,
        created.tid,
        &created.image_info,
    ) {
        cleanup_created_handles(&created);
        return status;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{
        NtClose, RtlCreateProcessParametersEx, RtlDestroyProcessParameters,
    };
    use std::ptr::null;

    fn make_minimal_pe64(dll: bool, machine: u16) -> Vec<u8> {
        let mut pe = vec![0u8; 512];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&0x80u32.to_le_bytes());
        let o = 0x80usize;
        pe[o..o + 4].copy_from_slice(b"PE\0\0");
        pe[o + 4..o + 6].copy_from_slice(&machine.to_le_bytes());
        pe[o + 20..o + 22].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        let chars: u16 = if dll { 0x2022 } else { 0x0022 };
        pe[o + 22..o + 24].copy_from_slice(&chars.to_le_bytes());
        let opt = o + 24;
        pe[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
        pe[opt + 4..opt + 8].copy_from_slice(&0x1000u32.to_le_bytes()); // SizeOfCode
        pe[opt + 16..opt + 20].copy_from_slice(&0x1234u32.to_le_bytes()); // EntryPoint RVA
        pe[opt + 24..opt + 32].copy_from_slice(&0x0000_0001_4000_0000u64.to_le_bytes()); // ImageBase
        pe[opt + 40..opt + 42].copy_from_slice(&6u16.to_le_bytes()); // MajorOS
        pe[opt + 42..opt + 44].copy_from_slice(&2u16.to_le_bytes()); // MinorOS
        pe[opt + 48..opt + 50].copy_from_slice(&6u16.to_le_bytes()); // MajorSubsys
        pe[opt + 50..opt + 52].copy_from_slice(&1u16.to_le_bytes()); // MinorSubsys
        pe[opt + 64..opt + 68].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes()); // CheckSum
        pe[opt + 68..opt + 70].copy_from_slice(&3u16.to_le_bytes()); // CUI
        pe[opt + 70..opt + 72].copy_from_slice(&0x0160u16.to_le_bytes()); // DllCharacteristics (DYNAMIC_BASE|NX|HIGH_ENTROPY)
        pe[opt + 72..opt + 80].copy_from_slice(&0x0010_0000u64.to_le_bytes()); // StackReserve
        pe[opt + 80..opt + 88].copy_from_slice(&0x0000_2000u64.to_le_bytes()); // StackCommit
        pe
    }

    #[test]
    fn win64_abi_signatures_and_access_mapping() {
        let _: unsafe extern "win64" fn(HANDLE) -> NTSTATUS = NtSuspendProcess;
        let _: unsafe extern "win64" fn(HANDLE) -> NTSTATUS = NtResumeProcess;
        let _: unsafe extern "win64" fn(HANDLE, u32, u32, u32, *mut HANDLE) -> NTSTATUS =
            NtGetNextProcess;
        let _: unsafe extern "win64" fn(
            *mut HANDLE,
            *mut HANDLE,
            u32,
            u32,
            *const c_void,
            *const c_void,
            u32,
            u32,
            *mut u8,
            *mut u8,
            *const u8,
        ) -> NTSTATUS = NtCreateUserProcess;
        let _: unsafe extern "win64" fn(
            *const UNICODE_STRING,
            u32,
            *mut u8,
            *const c_void,
            *const c_void,
            HANDLE,
            u8,
            HANDLE,
            HANDLE,
            *mut u8,
        ) -> NTSTATUS = RtlCreateUserProcess;

        assert_eq!(map_process_access(0), Err(STATUS_ACCESS_DENIED));
        assert_eq!(
            map_process_access(ACCESS_SYSTEM_SECURITY),
            Err(STATUS_PRIVILEGE_NOT_HELD)
        );
        assert_eq!(map_process_access(0x0040_0000), Err(STATUS_ACCESS_DENIED));
        assert_eq!(map_process_access(MAXIMUM_ALLOWED), Ok(PROCESS_ALL_ACCESS));
        assert_eq!(
            map_process_access(PROCESS_QUERY_INFORMATION),
            Ok(PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)
        );
        assert_eq!(
            map_process_access(PROCESS_QUERY_LIMITED_INFORMATION),
            Ok(PROCESS_QUERY_LIMITED_INFORMATION)
        );
        assert_eq!(
            map_thread_access(THREAD_QUERY_INFORMATION),
            Ok(THREAD_QUERY_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION)
        );
        assert_eq!(map_thread_access(0), Err(STATUS_ACCESS_DENIED));
    }

    #[test]
    fn get_next_process_enumerates_only_guest_processes_and_enforces_grants() {
        unsafe {
            let c1 = child::test_helpers::register_test_child(990_001, "C:\\Test\\child1.exe", None);
            let c2 = child::test_helpers::register_test_child(990_002, "C:\\Test\\child2.exe", Some(0));
            let c3 = child::test_helpers::register_test_child(990_003, "C:\\Test\\child3.exe", None);
            let _keep = (&c1, &c2, &c3);

            // Unaligned output buffer with sentinels.
            let mut slot = [0xAAu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<HANDLE>();

            // Invalid flags / attributes / access fail closed.
            assert_eq!(
                NtGetNextProcess(null_mut(), PROCESS_QUERY_LIMITED_INFORMATION, 0, 2, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned(), null_mut());
            assert_eq!(slot[0], 0xAA);
            assert_eq!(slot[9], 0xAA);
            assert_eq!(
                NtGetNextProcess(null_mut(), PROCESS_QUERY_LIMITED_INFORMATION, 0x200, 0, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(NtGetNextProcess(null_mut(), 0, 0, 0, out), STATUS_ACCESS_DENIED);
            assert_eq!(
                NtGetNextProcess(null_mut(), ACCESS_SYSTEM_SECURITY, 0, 0, out),
                STATUS_PRIVILEGE_NOT_HELD
            );
            assert_eq!(
                NtGetNextProcess(handles::CURRENT_THREAD, PROCESS_QUERY_LIMITED_INFORMATION, 0, 0, out),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtGetNextProcess(0x1234usize as HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, 0, 0, out),
                STATUS_INVALID_HANDLE
            );

            // Forward enumeration finds self -> 990_001 -> 990_003 (skips exited 990_002).
            let mut forward_pids = Vec::new();
            let mut prev = null_mut();
            loop {
                let status = NtGetNextProcess(
                    prev,
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    OBJ_INHERIT,
                    0,
                    out,
                );
                if status == STATUS_NO_MORE_ENTRIES {
                    assert_eq!(out.read_unaligned(), null_mut());
                    break;
                }
                assert_eq!(status, STATUS_SUCCESS);
                let h = out.read_unaligned();
                assert!(!h.is_null());
                assert_eq!(
                    handles::get_flags(h).unwrap_or(0) & handles::HANDLE_FLAG_INHERIT,
                    handles::HANDLE_FLAG_INHERIT
                );
                assert_eq!(
                    granted_access_for_handle(h),
                    Some(PROCESS_QUERY_LIMITED_INFORMATION)
                );
                // Grant enforcement: handle lacks PROCESS_SUSPEND_RESUME.
                assert_eq!(NtSuspendProcess(h), STATUS_ACCESS_DENIED);
                assert_eq!(NtResumeProcess(h), STATUS_ACCESS_DENIED);

                let pid = process::GetProcessId(h);
                forward_pids.push(pid);
                if !prev.is_null() {
                    assert_eq!(NtClose(prev), STATUS_SUCCESS);
                }
                prev = h;
            }
            if !prev.is_null() {
                assert_eq!(NtClose(prev), STATUS_SUCCESS);
            }
            let self_pid = std::process::id();
            assert_eq!(forward_pids, vec![self_pid, 990_001, 990_003]);

            // Reverse enumeration walks 990_003 -> 990_001 -> self.
            let mut rev_pids = Vec::new();
            let mut prev = null_mut();
            loop {
                let status = NtGetNextProcess(prev, PROCESS_SUSPEND_RESUME, 0, 1, out);
                if status == STATUS_NO_MORE_ENTRIES {
                    break;
                }
                assert_eq!(status, STATUS_SUCCESS);
                let h = out.read_unaligned();
                rev_pids.push(process::GetProcessId(h));
                if !prev.is_null() {
                    assert_eq!(NtClose(prev), STATUS_SUCCESS);
                }
                prev = h;
            }
            if !prev.is_null() {
                assert_eq!(NtClose(prev), STATUS_SUCCESS);
            }
            assert_eq!(rev_pids, vec![990_003, 990_001, self_pid]);
        }
    }

    #[test]
    fn suspend_and_resume_enforce_types_grants_and_lifecycle() {
        unsafe {
            assert_eq!(NtSuspendProcess(null_mut()), STATUS_INVALID_HANDLE);
            assert_eq!(NtResumeProcess(null_mut()), STATUS_INVALID_HANDLE);
            assert_eq!(
                NtSuspendProcess(handles::CURRENT_THREAD),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtResumeProcess(handles::CURRENT_THREAD),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            let ev = handles::insert(Arc::new(handles::Event::new(true, false, None)));
            assert_eq!(NtSuspendProcess(ev), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(NtResumeProcess(ev), STATUS_OBJECT_TYPE_MISMATCH);
            handles::close(ev);

            // Current process: suspend fails closed, resume succeeds.
            assert_eq!(NtSuspendProcess(handles::CURRENT_PROCESS), STATUS_NOT_SUPPORTED);
            assert_eq!(NtResumeProcess(handles::CURRENT_PROCESS), STATUS_SUCCESS);

            // Exited child returns STATUS_PROCESS_IS_TERMINATING; synthetic os_pid==0 child fails closed.
            let exited = child::test_helpers::register_test_child(990_010, "C:\\Test\\done.exe", Some(7));
            assert_eq!(NtSuspendProcess(exited.handle), 0xC000_010Au32 as i32);
            assert_eq!(NtResumeProcess(exited.handle), 0xC000_010Au32 as i32);

            let synthetic = child::test_helpers::register_test_child(990_011, "C:\\Test\\syn.exe", None);
            assert_eq!(NtSuspendProcess(synthetic.handle), STATUS_NOT_SUPPORTED);
            assert_eq!(NtResumeProcess(synthetic.handle), STATUS_NOT_SUPPORTED);
        }
    }

    #[test]
    fn pe_inspection_and_create_user_process_fail_closed_checks() {
        unsafe {
            let tmp_dir = std::env::temp_dir().join(format!(
                "win32_rt_user_proc_{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let pe64_path = tmp_dir.join("ok64.exe");
            let dll_path = tmp_dir.join("lib64.dll");
            let bad_mz_path = tmp_dir.join("script.sh");
            std::fs::write(&pe64_path, make_minimal_pe64(false, IMAGE_FILE_MACHINE_AMD64)).unwrap();
            std::fs::write(&dll_path, make_minimal_pe64(true, IMAGE_FILE_MACHINE_AMD64)).unwrap();
            std::fs::write(&bad_mz_path, b"#!/bin/sh\nexit 0\n").unwrap();

            let info = inspect_pe_image(&pe64_path, 0).expect("valid PE64");
            assert_eq!(info.machine, IMAGE_FILE_MACHINE_AMD64);
            assert_eq!(
                u64::from_le_bytes(info.bytes[0x00..0x08].try_into().unwrap()),
                0x0000_0001_4000_1234
            );
            assert_eq!(
                u64::from_le_bytes(info.bytes[0x10..0x18].try_into().unwrap()),
                0x0010_0000
            );
            assert_eq!(
                u64::from_le_bytes(info.bytes[0x18..0x20].try_into().unwrap()),
                0x0000_2000
            );
            assert_eq!(u32::from_le_bytes(info.bytes[0x20..0x24].try_into().unwrap()), 3);
            assert_eq!(
                u16::from_le_bytes(info.bytes[0x30..0x32].try_into().unwrap()),
                IMAGE_FILE_MACHINE_AMD64
            );
            assert_eq!(info.bytes[0x32], 1);
            assert_eq!(info.bytes[0x33], 0x04);
            assert_eq!(u32::from_le_bytes(info.bytes[0x38..0x3C].try_into().unwrap()), 512);
            assert_eq!(
                u32::from_le_bytes(info.bytes[0x3C..0x40].try_into().unwrap()),
                0xCAFE_BABE
            );

            assert_eq!(
                inspect_pe_image(&dll_path, 0).unwrap_err(),
                layout::STATUS_INVALID_IMAGE_FORMAT
            );
            assert_eq!(
                inspect_pe_image(&bad_mz_path, 0).unwrap_err(),
                layout::STATUS_INVALID_IMAGE_NOT_MZ
            );
            assert_eq!(
                inspect_pe_image(&tmp_dir, 0).unwrap_err(),
                super::super::STATUS_FILE_IS_A_DIRECTORY
            );

            // NtCreateUserProcess & RtlCreateUserProcess ABI and fail-closed validation.
            let img_utf16: Vec<u16> = "\\??\\C:\\Missing\\none.exe"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let img_us = UNICODE_STRING {
                len: ((img_utf16.len() - 1) * 2) as u16,
                max: (img_utf16.len() * 2) as u16,
                buf: img_utf16.as_ptr().cast_mut(),
            };
            let mut params = null_mut();
            assert_eq!(
                RtlCreateProcessParametersEx(
                    &mut params,
                    &img_us,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    0, // denormalized on purpose to verify RtlCreateUserProcess normalizes it
                ),
                STATUS_SUCCESS
            );
            assert!(!params.is_null());

            let mut proc_h = 0x55usize as HANDLE;
            let mut thread_h = 0x66usize as HANDLE;
            let mut ci = [0u8; PS_CREATE_INFO_SIZE + 2];
            let ci_ptr = ci.as_mut_ptr().add(1);
            ci_ptr
                .cast::<usize>()
                .write_unaligned(PS_CREATE_INFO_SIZE);

            let mut attr_buf = [0u8; 8 + PS_ATTRIBUTE_SIZE];
            attr_buf[0..8].copy_from_slice(&(8 + PS_ATTRIBUTE_SIZE).to_le_bytes());
            attr_buf[8..16].copy_from_slice(&PS_ATTRIBUTE_IMAGE_NAME.to_le_bytes());
            attr_buf[16..24].copy_from_slice(&(((img_utf16.len() - 1) * 2) as usize).to_le_bytes());
            attr_buf[24..32].copy_from_slice(&(img_utf16.as_ptr() as usize).to_le_bytes());

            // HIDE_FROM_DEBUGGER -> STATUS_INVALID_PARAMETER (Wine tests/thread.c).
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    THREAD_CREATE_FLAGS_CREATE_SUSPENDED | THREAD_CREATE_FLAGS_HIDE_FROM_DEBUGGER,
                    params,
                    ci_ptr,
                    attr_buf.as_ptr(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(proc_h as usize, 0x55);
            assert_eq!(thread_h as usize, 0x66);

            // Unsupported process flag fails closed with STATUS_NOT_SUPPORTED.
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0x40, // PROCESS_CREATE_FLAGS_PROTECTED_PROCESS
                    0,
                    params,
                    ci_ptr,
                    attr_buf.as_ptr(),
                ),
                STATUS_NOT_SUPPORTED
            );

            // RtlCreateUserProcess normalizes denormalized params, rejects SD, and rejects non-NT paths.
            let mut rtl_info = [0xCCu8; RTL_USER_PROCESS_INFORMATION_SIZE + 2];
            let rtl_ptr = rtl_info.as_mut_ptr().add(1);
            assert_eq!(
                RtlCreateUserProcess(
                    &img_us,
                    OBJ_CASE_INSENSITIVE,
                    params,
                    1usize as *const c_void,
                    null(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    rtl_ptr,
                ),
                STATUS_NOT_SUPPORTED
            );
            // Params were normalized by RtlCreateUserProcess.
            assert_eq!(params.add(8).cast::<u32>().read_unaligned() & 1, 1);
            assert_eq!(rtl_info[0], 0xCC);
            assert_eq!(rtl_info[1], 0xCC);

            // Non-NT DOS path fails with STATUS_OBJECT_PATH_SYNTAX_BAD.
            let dos_utf16: Vec<u16> = "C:\\bad.exe".encode_utf16().chain(std::iter::once(0)).collect();
            let dos_us = UNICODE_STRING {
                len: ((dos_utf16.len() - 1) * 2) as u16,
                max: (dos_utf16.len() * 2) as u16,
                buf: dos_utf16.as_ptr().cast_mut(),
            };
            assert_eq!(
                RtlCreateUserProcess(
                    &dos_us,
                    0,
                    params,
                    null(),
                    null(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    rtl_ptr,
                ),
                layout::STATUS_OBJECT_PATH_SYNTAX_BAD
            );

            RtlDestroyProcessParameters(params);
            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }

    #[test]
    fn create_user_process_enforces_parent_grants_and_rejects_unsupported_attributes() {
        unsafe {
            let img_utf16: Vec<u16> = "\\??\\C:\\Missing\\none.exe"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let img_us = UNICODE_STRING {
                len: ((img_utf16.len() - 1) * 2) as u16,
                max: (img_utf16.len() * 2) as u16,
                buf: img_utf16.as_ptr().cast_mut(),
            };
            let mut params = null_mut();
            assert_eq!(
                RtlCreateProcessParametersEx(
                    &mut params,
                    &img_us,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    1,
                ),
                STATUS_SUCCESS
            );

            let mut proc_h = null_mut();
            let mut thread_h = null_mut();
            let mut ci = [0u8; PS_CREATE_INFO_SIZE];
            ci[0..8].copy_from_slice(&PS_CREATE_INFO_SIZE.to_le_bytes());

            // Bad PS_CREATE_INFO size and non-zero initial state.
            let mut bad_ci = [0u8; PS_CREATE_INFO_SIZE];
            bad_ci[0..8].copy_from_slice(&40usize.to_le_bytes());
            let mut one_attr = [0u8; 8 + PS_ATTRIBUTE_SIZE];
            one_attr[0..8].copy_from_slice(&(8 + PS_ATTRIBUTE_SIZE).to_le_bytes());
            one_attr[8..16].copy_from_slice(&PS_ATTRIBUTE_IMAGE_NAME.to_le_bytes());
            one_attr[16..24]
                .copy_from_slice(&(((img_utf16.len() - 1) * 2) as usize).to_le_bytes());
            one_attr[24..32].copy_from_slice(&(img_utf16.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    0,
                    params,
                    bad_ci.as_mut_ptr(),
                    one_attr.as_ptr(),
                ),
                STATUS_INVALID_PARAMETER
            );
            bad_ci[0..8].copy_from_slice(&PS_CREATE_INFO_SIZE.to_le_bytes());
            bad_ci[8..12].copy_from_slice(&1u32.to_le_bytes());
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    0,
                    params,
                    bad_ci.as_mut_ptr(),
                    one_attr.as_ptr(),
                ),
                STATUS_INVALID_PARAMETER
            );

            // Restricted parent handle (no PROCESS_CREATE_PROCESS) -> STATUS_ACCESS_DENIED.
            let mut ro_self = null_mut();
            assert_eq!(
                NtGetNextProcess(
                    null_mut(),
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    0,
                    &mut ro_self
                ),
                STATUS_SUCCESS
            );
            let mut two_attrs = [0u8; 8 + 2 * PS_ATTRIBUTE_SIZE];
            two_attrs[0..8].copy_from_slice(&(8 + 2 * PS_ATTRIBUTE_SIZE).to_le_bytes());
            two_attrs[8..8 + PS_ATTRIBUTE_SIZE]
                .copy_from_slice(&one_attr[8..8 + PS_ATTRIBUTE_SIZE]);
            let second = 8 + PS_ATTRIBUTE_SIZE;
            two_attrs[second..second + 8].copy_from_slice(&PS_ATTRIBUTE_PARENT_PROCESS.to_le_bytes());
            two_attrs[second + 8..second + 16].copy_from_slice(&8usize.to_le_bytes());
            two_attrs[second + 16..second + 24]
                .copy_from_slice(&(ro_self as usize).to_le_bytes());
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    0,
                    params,
                    ci.as_mut_ptr(),
                    two_attrs.as_ptr(),
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtClose(ro_self), STATUS_SUCCESS);

            // Unsupported output attribute (PS_ATTRIBUTE_TEB_ADDRESS) -> STATUS_NOT_SUPPORTED.
            let mut teb_slot = 0usize;
            two_attrs[second..second + 8].copy_from_slice(&PS_ATTRIBUTE_TEB_ADDRESS.to_le_bytes());
            two_attrs[second + 8..second + 16].copy_from_slice(&8usize.to_le_bytes());
            two_attrs[second + 16..second + 24]
                .copy_from_slice(&(&mut teb_slot as *mut usize as usize).to_le_bytes());
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    0,
                    params,
                    ci.as_mut_ptr(),
                    two_attrs.as_ptr(),
                ),
                STATUS_NOT_SUPPORTED
            );

            // Unsupported PS_ATTRIBUTE_JOB_LIST -> STATUS_NOT_SUPPORTED.
            two_attrs[second..second + 8].copy_from_slice(&PS_ATTRIBUTE_JOB_LIST.to_le_bytes());
            assert_eq!(
                NtCreateUserProcess(
                    &mut proc_h,
                    &mut thread_h,
                    PROCESS_ALL_ACCESS,
                    THREAD_ALL_ACCESS,
                    null(),
                    null(),
                    0,
                    0,
                    params,
                    ci.as_mut_ptr(),
                    two_attrs.as_ptr(),
                ),
                STATUS_NOT_SUPPORTED
            );

            RtlDestroyProcessParameters(params);
        }
    }
}
