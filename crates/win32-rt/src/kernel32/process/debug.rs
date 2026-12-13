//! Local guest debug-object adapters. Adapted from Wine 12.0-rc2
//! dlls/kernel32/debugger.c and dlls/kernelbase/{sync,debug}.c,
//! Alexandre Julliard 1998, 1999. LGPL-2.1-or-later.
//! The NT provider supports detached objects only. It never attaches
//! to a host task or starts a remote thread.

use crate::kernel32::guest;
use crate::ntdll;
use crate::types::{BOOL, HANDLE, NTSTATUS, TRUE};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

unsafe fn check(status: NTSTATUS) -> BOOL {
    if status < 0 {
        guest::fail(ntdll::RtlNtStatusToDosError(status))
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DebugSetProcessKillOnExit(kill: BOOL) -> BOOL {
    let flag = u32::from(kill != 0);
    check(ntdll::NtSetInformationDebugObject(
        ntdll::DbgUiGetThreadDebugObject(),
        1,
        (&flag as *const u32).cast(),
        4,
        null_mut(),
    ))
}

pub unsafe extern "win64" fn DebugBreakProcess(process: HANDLE) -> BOOL {
    check(ntdll::DbgUiIssueRemoteBreakin(process))
}

pub unsafe extern "win64" fn ContinueDebugEvent(pid: u32, tid: u32, status: u32) -> BOOL {
    let client = [pid as usize, tid as usize];
    check(ntdll::DbgUiContinue(
        client.as_ptr().cast(),
        status as NTSTATUS,
    ))
}

fn wide_message(state: &[u8; 184]) -> bool {
    // DBGUI_WAIT_STATE_CHANGE::StateInfo.Exception contains a Win64
    // EXCEPTION_RECORD at offset 24 with NumberParameters at +24.
    state[..4] == 6u32.to_le_bytes()
        && state[24..28] == 0x4001_000au32.to_le_bytes()
        && u32::from_le_bytes(state[48..52].try_into().unwrap()) >= 2
}

unsafe fn wait(event: *mut c_void, ms: u32, unicode: bool) -> BOOL {
    let relative = -i64::from(ms) * 10_000;
    let deadline = if ms == u32::MAX {
        null()
    } else {
        &relative as *const i64
    };
    let mut state = [0; 184];
    loop {
        match ntdll::DbgUiWaitStateChange(state.as_mut_ptr().cast(), deadline) {
            0 if !unicode && wide_message(&state) => {
                // The legacy waiter requests ANSI re-delivery.
                let status =
                    ntdll::DbgUiContinue(state.as_ptr().add(8).cast(), 0x8001_0001u32 as i32);
                if status < 0 {
                    return check(status);
                }
            }
            0 => {
                return check(ntdll::DbgUiConvertStateChangeStructure(
                    state.as_ptr().cast(),
                    event,
                ))
            }
            ntdll::STATUS_USER_APC => continue,
            ntdll::STATUS_TIMEOUT => return guest::fail(121), // ERROR_SEM_TIMEOUT
            status => return check(status),
        }
    }
}

pub unsafe extern "win64" fn WaitForDebugEvent(event: *mut c_void, ms: u32) -> BOOL {
    wait(event, ms, false)
}

pub unsafe extern "win64" fn WaitForDebugEventEx(event: *mut c_void, ms: u32) -> BOOL {
    wait(event, ms, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_poll_keeps_event_untouched_and_reports_sem_timeout() {
        unsafe {
            let original = ntdll::DbgUiGetThreadDebugObject();
            ntdll::DbgUiSetThreadDebugObject(null_mut());
            assert_eq!(ntdll::DbgUiConnectToDbg(), 0);
            let object = ntdll::DbgUiGetThreadDebugObject();
            assert_eq!(DebugSetProcessKillOnExit(0), TRUE);
            let mut event = [0xcc; 176];
            assert_eq!(WaitForDebugEvent(event.as_mut_ptr().cast(), 0), 0);
            assert_eq!(crate::teb::last_error(), 121);
            assert_eq!(WaitForDebugEventEx(event.as_mut_ptr().cast(), 0), 0);
            assert_eq!(event, [0xcc; 176]);
            ntdll::DbgUiSetThreadDebugObject(original);
            assert!(crate::handles::close(object));
        }
        let mut state = [0; 184];
        state[0] = 6;
        state[24..28].copy_from_slice(&0x4001_000au32.to_le_bytes());
        assert!(!wide_message(&state));
        state[48] = 2;
        assert!(wide_message(&state));
    }
}
