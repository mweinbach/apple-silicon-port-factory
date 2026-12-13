//! Local debugger object lifetimes, empty waits and DEBUG_EVENT conversion.
//! No process attachment or foreign thread operation. ABI and conversion
//! rules from Wine 12.0-rc2 dlls/ntdll/{process,unix/sync}.c, include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner and 2018 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{read, writable, write},
    sync_objects::Attributes,
    OBJ_INHERIT, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_PORT_NOT_SET, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::{
    handles::{self, KObject},
    teb,
    types::{HANDLE, NTSTATUS},
};
use std::{
    any::Any,
    ffi::c_void,
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const DEBUGGER_INACTIVE: NTSTATUS = 0xc000_0354u32 as i32;
const DEBUG_ALL_ACCESS: u32 = 0x1f000f;
const DBG_SS_RESERVED_1: usize = 0x16a8;

struct DebugObject {
    available: handles::Event,
    access: u32,
    kill_on_close: AtomicBool,
}

pub(super) fn granted_access(obj: &dyn KObject) -> Option<u32> {
    obj.as_any().downcast_ref::<DebugObject>().map(|value| value.access)
}

impl KObject for DebugObject {
    fn type_name(&self) -> &'static str {
        "DebugObject"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn handles::Waitable> {
        (self.access & 0x10_0000 != 0).then_some(&self.available as &dyn handles::Waitable)
    }
    fn wait_error(&self) -> u32 {
        crate::types::err::ERROR_ACCESS_DENIED
    }
}

fn debug(handle: HANDLE, right: u32) -> Result<Arc<DebugObject>, NTSTATUS> {
    let Some(obj) = handles::get_as::<DebugObject>(handle) else {
        return Err(if handles::get(handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        });
    };
    if obj.access & right != right {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(obj)
}

pub unsafe extern "win64" fn NtCreateDebugObject(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    flags: u32,
) -> NTSTATUS {
    if writable(output.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if flags & !1 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let attr = match Attributes::parse(attributes) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if attr.name.is_some() {
        return STATUS_NOT_SUPPORTED;
    }
    let mut grant = access & DEBUG_ALL_ACCESS;
    if access & 0x1200_0000 != 0 {
        grant = DEBUG_ALL_ACCESS;
    }
    if access & 0x8000_0000 != 0 {
        grant |= 0x20001;
    }
    if access & 0x4000_0000 != 0 {
        grant |= 0x2000e;
    }
    if access & 0x2000_0000 != 0 {
        grant |= 0x120000;
    }
    let inherit = if attr.flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let handle = handles::insert_with_flags(
        Arc::new(DebugObject {
            available: handles::Event::new(true, false, None),
            access: grant,
            kill_on_close: AtomicBool::new(flags != 0),
        }),
        inherit,
    );
    if let Err(e) = write(output.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return e;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtSetInformationDebugObject(
    handle: HANDLE,
    class: u32,
    input: *const c_void,
    bytes: u32,
    returned: *mut u32,
) -> NTSTATUS {
    if class != 1 {
        return STATUS_INVALID_PARAMETER;
    }
    if !returned.is_null() && writable(returned.cast(), 4).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if bytes != 4 {
        if !returned.is_null() {
            let _ = write(returned.cast(), &4u32.to_le_bytes());
        }
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let Ok(flags) = read(input.cast()).map(u32::from_le_bytes) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if flags & !1 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let obj = match debug(handle, 4) {
        Ok(v) => v,
        Err(e) => return e,
    };
    obj.kill_on_close.store(flags != 0, Ordering::Release);
    if !returned.is_null() {
        let _ = write(returned.cast(), &[0; 4]);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtWaitForDebugEvent(
    handle: HANDLE,
    alertable: u8,
    timeout: *const i64,
    state: *mut c_void,
) -> NTSTATUS {
    let obj = match debug(handle, 1) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let delay = match super::checked_wait_timeout(timeout) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if writable(state.cast(), 184).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    // A detached debug object has no queued events. Its wait is still
    // interruptible by a local APC. Pin the object over the entire wait.
    match handles::wait_for_duration(&[obj], false, delay, alertable != 0) {
        handles::WaitResult::Timeout => super::STATUS_TIMEOUT,
        handles::WaitResult::IoCompletion => super::alerts::interruption(),
        handles::WaitResult::Failed(crate::types::err::ERROR_ACCESS_DENIED) => STATUS_ACCESS_DENIED,
        handles::WaitResult::Failed(_) => STATUS_INVALID_HANDLE,
        _ => STATUS_PORT_NOT_SET,
    }
}

pub unsafe extern "win64" fn NtDebugContinue(
    handle: HANDLE,
    client: *const c_void,
    status: NTSTATUS,
) -> NTSTATUS {
    if !matches!(
        status as u32,
        0x8001_0001 | 0x0001_0001 | 0x0001_0002 | 0x4001_0001
    ) {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(e) = debug(handle, 1) {
        return e;
    }
    let Ok(ids) = read::<16>(client.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let pid = u64::from_le_bytes(ids[..8].try_into().unwrap());
    let tid = u64::from_le_bytes(ids[8..].try_into().unwrap());
    if pid != libc::getpid() as u64 || tid == 0 {
        return 0xc000_000bu32 as i32;
    }
    // Never acknowledge an event the object did not return.
    STATUS_PORT_NOT_SET
}

pub unsafe extern "win64" fn NtDebugActiveProcess(process: HANDLE, handle: HANDLE) -> NTSTATUS {
    if super::RtlIsCurrentProcess(process) == 0 && handles::get(process).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if let Err(e) = debug(handle, 2) {
        return e;
    }
    log::debug!("NtDebugActiveProcess: guest debugger attachment unavailable");
    STATUS_ACCESS_DENIED
}

pub unsafe extern "win64" fn NtRemoveProcessDebug(process: HANDLE, handle: HANDLE) -> NTSTATUS {
    if super::RtlIsCurrentProcess(process) == 0 && handles::get(process).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    if let Err(e) = debug(handle, 2) {
        return e;
    }
    STATUS_PORT_NOT_SET
}

pub unsafe extern "win64" fn NtSystemDebugControl(
    _command: u32,
    input: *const c_void,
    in_bytes: u32,
    output: *mut c_void,
    out_bytes: u32,
    _returned: *mut u32,
) -> NTSTATUS {
    if (input.is_null() && in_bytes != 0) || (output.is_null() && out_bytes != 0) {
        return STATUS_ACCESS_VIOLATION;
    }
    DEBUGGER_INACTIVE
}

pub unsafe extern "win64" fn DbgUiGetThreadDebugObject() -> HANDLE {
    teb::field(teb::current(), DBG_SS_RESERVED_1)
}

pub unsafe extern "win64" fn DbgUiSetThreadDebugObject(object: HANDLE) {
    teb::set_field(teb::current(), DBG_SS_RESERVED_1, object);
}

pub unsafe extern "win64" fn DbgUiConnectToDbg() -> NTSTATUS {
    if !DbgUiGetThreadDebugObject().is_null() {
        return STATUS_SUCCESS;
    }
    let mut handle = null_mut();
    let status = NtCreateDebugObject(&mut handle, DEBUG_ALL_ACCESS, null_mut(), 1);
    if status == STATUS_SUCCESS {
        DbgUiSetThreadDebugObject(handle);
    }
    status
}

pub unsafe extern "win64" fn DbgUiContinue(client: *const c_void, status: NTSTATUS) -> NTSTATUS {
    NtDebugContinue(DbgUiGetThreadDebugObject(), client, status)
}

pub unsafe extern "win64" fn DbgUiWaitStateChange(
    state: *mut c_void,
    timeout: *const i64,
) -> NTSTATUS {
    NtWaitForDebugEvent(DbgUiGetThreadDebugObject(), 1, timeout, state)
}

pub unsafe extern "win64" fn DbgUiDebugActiveProcess(process: HANDLE) -> NTSTATUS {
    NtDebugActiveProcess(process, DbgUiGetThreadDebugObject())
}
pub unsafe extern "win64" fn DbgUiStopDebugging(process: HANDLE) -> NTSTATUS {
    NtRemoveProcessDebug(process, DbgUiGetThreadDebugObject())
}
pub unsafe extern "win64" fn DbgUiIssueRemoteBreakin(process: HANDLE) -> NTSTATUS {
    if super::RtlIsCurrentProcess(process) == 0 && handles::get(process).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    STATUS_ACCESS_DENIED
}

pub unsafe extern "win64" fn DbgUiRemoteBreakin(_arg: *mut c_void) {
    // Wine signal_x86_64.c exits the calling guest thread when detached.
    // A host thread adopted just to service an API is never a guest worker.
    if crate::thread::current_thread_object().is_some_and(|worker| {
        crate::thread::find_by_tid(teb::thread_id())
            .is_some_and(|live| Arc::ptr_eq(&worker, &live))
    }) {
        crate::thread::exit_current_thread(0);
    }
    log::warn!("DbgUiRemoteBreakin outside a guest worker");
}

unsafe fn thread_base(handle: &[u8]) -> [u8; 8] {
    let handle = usize::from_le_bytes(handle.try_into().unwrap()) as HANDLE;
    let mut basic = [0u8; 48];
    if super::NtQueryInformationThread(handle, 0, basic.as_mut_ptr(), 48, null_mut())
        != STATUS_SUCCESS
    {
        return [0; 8];
    }
    basic[8..16].try_into().unwrap()
}

pub unsafe extern "win64" fn DbgUiConvertStateChangeStructure(
    state: *const c_void,
    event: *mut c_void,
) -> NTSTATUS {
    // DBGUI_WAIT_STATE_CHANGE is 184 bytes including CLIENT_ID and
    // DBGKM_EXCEPTION. DEBUG_EVENT's union begins at byte 16, not 12.
    let Ok(record) = read::<184>(state.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let state = u32::from_le_bytes(record[..4].try_into().unwrap());
    let info = &record[24..];
    let word = |at: usize| u32::from_le_bytes(info[at..at + 4].try_into().unwrap());
    let mut data = [0u8; 160];
    let (kind, count): (u32, usize) = match state {
        2 => {
            data[..8].copy_from_slice(&info[..8]);
            data[8..16].copy_from_slice(&thread_base(&info[..8]));
            data[16..24].copy_from_slice(&info[16..24]);
            (2, 24)
        }
        3 => {
            data[..8].copy_from_slice(&info[24..32]);
            data[8..24].copy_from_slice(&info[..16]);
            data[24..40].copy_from_slice(&info[32..48]);
            data[40..48].copy_from_slice(&thread_base(&info[8..16]));
            data[48..56].copy_from_slice(&info[56..64]);
            data[64] = 1;
            (3, 66)
        }
        4 | 5 => {
            data[..4].copy_from_slice(&info[..4]);
            (state, 4)
        }
        6..=8 => match (word(0), word(24)) {
            (0x4001_0006 | 0x4001_000a, 2..) => {
                data[..8].copy_from_slice(&info[40..48]);
                data[8] = (word(0) == 0x4001_000a) as u8;
                data[10..12].copy_from_slice(&info[32..34]);
                (8, 12)
            }
            (0x4001_0007, 2..) => {
                data[..4].copy_from_slice(&info[32..36]);
                data[4..8].copy_from_slice(&info[40..44]);
                (9, 8)
            }
            _ => {
                data[..156].copy_from_slice(&info[..156]);
                (1, 156)
            }
        },
        9 => {
            data[..32].copy_from_slice(&info[..32]);
            data[32] = 1;
            (6, 34)
        }
        10 => {
            data[..8].copy_from_slice(&info[..8]);
            (7, 8)
        }
        _ => return STATUS_UNSUCCESSFUL,
    };
    let out = event.cast::<u8>();
    if writable(out, 176).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut header = [0u8; 12];
    header[..4].copy_from_slice(&kind.to_le_bytes());
    header[4..8].copy_from_slice(&record[8..12]);
    header[8..12].copy_from_slice(&record[16..20]);
    if let Err(e) = write(out.add(16), &data[..count]).and_then(|_| write(out, &header)) {
        return e;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    #[test]
    fn local_debug_object_and_empty_poll() {
        unsafe {
            let saved = DbgUiGetThreadDebugObject();
            DbgUiSetThreadDebugObject(null_mut());
            assert_eq!(DbgUiConnectToDbg(), STATUS_SUCCESS);
            let handle = DbgUiGetThreadDebugObject();
            assert!(!handle.is_null());
            assert_eq!(DbgUiConnectToDbg(), STATUS_SUCCESS);
            assert_eq!(DbgUiGetThreadDebugObject(), handle);
            let mut state = [0x88u8; 185];
            let output = state.as_mut_ptr().add(1).cast();
            assert_eq!(
                NtWaitForDebugEvent(handle, 0, &0, output),
                super::super::STATUS_TIMEOUT
            );
            assert_eq!(state, [0x88; 185]);
            let mut needed = 188;
            let zero = &0u32 as *const u32;
            assert_eq!(
                NtSetInformationDebugObject(handle, 1, zero.cast(), 3, &mut needed),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(needed, 4);
            assert_eq!(
                NtSetInformationDebugObject(handle, 1, zero.cast(), 4, &mut needed),
                STATUS_SUCCESS
            );
            assert_eq!(needed, 0);
            assert!(!debug(handle, 4)
                .unwrap()
                .kill_on_close
                .load(Ordering::Acquire));
            assert_eq!(DbgUiContinue(null(), 0), STATUS_INVALID_PARAMETER);
            DbgUiSetThreadDebugObject(saved);
            assert!(handles::close(handle));
            assert_eq!(
                NtWaitForDebugEvent(handle, 0, &0, output),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn unaligned_local_debug_event_records_and_guards() {
        unsafe {
            let mut out = [0xeau8; 178];
            let mut raw = [0u8; 185];
            let event = out.as_mut_ptr().add(1).cast();
            assert_eq!(
                DbgUiConvertStateChangeStructure(raw.as_ptr().add(1).cast(), event),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(out, [0xea; 178]);
            raw[1] = 5;
            raw[9] = 8;
            raw[17] = 9;
            raw[25] = 55;
            assert_eq!(
                DbgUiConvertStateChangeStructure(raw.as_ptr().add(1).cast(), event),
                STATUS_SUCCESS
            );
            assert_eq!([out[1], out[5], out[9], out[17]], [5, 8, 9, 55]);
            assert_eq!((out[0], out[21], out[177]), (0xea, 0xea, 0xea));
            raw[1] = 6;
            raw[25..29].copy_from_slice(&0x4001000au32.to_le_bytes());
            raw[49] = 2;
            raw[57] = 13;
            raw[65] = 94;
            assert_eq!(
                DbgUiConvertStateChangeStructure(raw.as_ptr().add(1).cast(), event),
                STATUS_SUCCESS
            );
            assert_eq!([out[1], out[17], out[25], out[27]], [8, 94, 1, 13]);
            raw[49] = 1;
            assert_eq!(
                DbgUiConvertStateChangeStructure(raw.as_ptr().add(1).cast(), event),
                STATUS_SUCCESS
            );
            assert_eq!([out[1], out[17], out[41]], [1, 10, 1]);
            assert_eq!((out[0], out[177]), (0xea, 0xea));
        }
    }
}
