//! Per-session symbol notifications. Adapted from Wine 12.0-rc2
//! dlls/dbghelp/dbghelp.c and include/dbghelp.h. Copyright Eric Youngdale
//! 1993 and Eric Pouech 2000-2007. LGPL-2.1-or-later.

use super::{proc_key, sym_table};
use crate::types::*;
use std::ffi::c_void;

// Guest callbacks may be unaligned and can be unloaded between calls.
// Reject unreadable addresses and unregistered host instructions before
// the Win64 dispatcher sees either.
pub(super) fn callable(ptr: *const c_void) -> bool {
    !ptr.is_null()
        && crate::kernel32::memory::inaccessible(ptr as usize, 1, false).is_none()
        && !crate::is_unregistered_host_text(ptr as usize)
}

#[derive(Clone, Copy)]
pub(super) struct Registration {
    entry: usize,
    context: u64,
    wide: bool,
}

unsafe fn register(process: HANDLE, callback: *const c_void, context: u64, wide: bool) -> BOOL {
    let mut sessions = sym_table().lock().unwrap();
    let Some(state) = sessions.get_mut(&proc_key(process)) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !callback.is_null() && !callable(callback) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    state.registration = (!callback.is_null()).then_some(Registration {
        entry: callback as usize,
        context,
        wide,
    });
    TRUE
}

pub unsafe extern "win64" fn SymRegisterCallback64(
    process: HANDLE,
    callback: *const c_void,
    context: u64,
) -> BOOL {
    register(process, callback, context, false)
}

pub unsafe extern "win64" fn SymRegisterCallbackW64(
    process: HANDLE,
    callback: *const c_void,
    context: u64,
) -> BOOL {
    register(process, callback, context, true)
}

fn active_sessions() -> Vec<usize> {
    sym_table().lock().unwrap().keys().copied().collect()
}

pub unsafe extern "win64" fn SymEnumProcesses(
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    if !callable(callback) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // This enumerates only the caller's DbgHelp sessions, including arbitrary
    // tokens supplied to SymInitialize. It never queries the operating system.
    for key in active_sessions() {
        if !callable(callback) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if crate::call_guest8(
            callback as usize,
            key as u64,
            context as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL
            == FALSE
        {
            break;
        }
    }
    TRUE
}

fn registration(key: usize) -> Option<Registration> {
    sym_table().lock().unwrap().get(&key)?.registration
}

impl Registration {
    unsafe fn invoke(self, key: usize, action: u32, data: u64) -> bool {
        if !callable(self.entry as *const c_void) {
            return false;
        }
        crate::call_guest8(
            self.entry,
            key as u64,
            action as u64,
            data,
            self.context,
            0,
            0,
            0,
            0,
        ) as BOOL
            != FALSE
    }
}

pub(super) unsafe fn options_changed(opts: u32) {
    // Microsoft specifies SymGetOptions inside CBA_SET_OPTIONS. Publish the
    // value before notification. Recheck registration after every callback
    // because a caller can clean up or replace another session's callback.
    for key in active_sessions() {
        if let Some(cb) = registration(key) {
            let mut copy = opts;
            cb.invoke(key, 8, std::ptr::addr_of_mut!(copy) as u64);
        }
    }
}

// IMAGEHLP_DEFERRED_SYMBOL_LOAD64 and IMAGEHLP_DEFERRED_SYMBOL_LOADW64 have
// different filename lengths as well as different character widths.
#[repr(C)]
struct Deferred<T, const N: usize> {
    size: u32,
    base: u64,
    checksum: u32,
    timestamp: u32,
    filename: [T; N],
    reparse: u8,
    file: HANDLE,
    flags: u32,
}
type DeferredA = Deferred<u8, 260>;
type DeferredW = Deferred<u16, 261>;
const _: () = assert!(std::mem::size_of::<DeferredA>() == 304);
const _: () = assert!(std::mem::size_of::<DeferredW>() == 568);

pub(super) unsafe fn cancel_symbol_search(process: HANDLE, dir: &str) -> bool {
    let key = proc_key(process);
    let Some(cb) = registration(key) else {
        return false;
    };
    const CANCEL: u32 = 7;
    if cb.wide {
        let mut record: DeferredW = std::mem::zeroed();
        record.size = std::mem::size_of::<DeferredW>() as u32;
        crate::strings::write_wide_z(record.filename.as_mut_ptr(), 261, dir);
        cb.invoke(key, CANCEL, std::ptr::addr_of_mut!(record) as u64)
    } else {
        let mut record: DeferredA = std::mem::zeroed();
        record.size = std::mem::size_of::<DeferredA>() as u32;
        let n = dir.len().min(record.filename.len() - 1);
        record.filename[..n].copy_from_slice(&dir.as_bytes()[..n]);
        cb.invoke(key, CANCEL, std::ptr::addr_of_mut!(record) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SymCleanup, SymGetOptions, SymInitialize, SymSetOptions};
    use super::*;
    use std::ptr::{addr_of_mut, null};

    #[test]
    fn callback_round_trip_is_reentrant_and_tracks_ansi_or_wide_layout() {
        unsafe extern "win64" fn cb(process: HANDLE, action: u32, data: u64, ctx: u64) -> BOOL {
            let seen = &mut *(ctx as *mut Vec<(u32, u32, String)>);
            let len = (data as *const u32).read_unaligned();
            let path = match (action, len) {
                (7, 304) => crate::strings::from_ansi((data + 24) as LPCSTR),
                (7, 568) => crate::strings::from_wide((data + 24) as LPCWSTR),
                _ => String::new(),
            };
            seen.push((action, SymGetOptions(), path));
            if action == 8 {
                SymRegisterCallback64(process, null(), 0);
            }
            TRUE
        }
        unsafe {
            let process = 0x2bdf_0123usize as HANDLE;
            let old = SymGetOptions();
            let mut seen = Vec::<(u32, u32, String)>::new();
            let ctx = addr_of_mut!(seen) as u64;
            let callback = cb as *const c_void;
            assert_eq!(SymRegisterCallback64(process, callback, ctx), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            assert_eq!(SymRegisterCallback64(process, callback, ctx), TRUE);
            assert_eq!(
                SymRegisterCallbackW64(process, 1usize as *const c_void, ctx),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(cancel_symbol_search(process, "one"));
            assert_eq!(SymRegisterCallbackW64(process, callback, ctx), TRUE);
            assert!(cancel_symbol_search(process, "二"));
            let new = old ^ 8;
            assert_eq!(SymSetOptions(new), new);
            assert!(!cancel_symbol_search(process, "three"));
            SymSetOptions(old);
            assert_eq!(SymCleanup(process), TRUE);
            assert_eq!(
                seen,
                [
                    (7, old, "one".into()),
                    (7, old, "二".into()),
                    (8, new, "".into())
                ]
            );
        }
    }

    #[test]
    fn enumerate_session_tokens_while_removing_current_session() {
        unsafe extern "win64" fn visit(h: HANDLE, ctx: *mut c_void) -> BOOL {
            let target = ctx.cast::<HANDLE>().read_unaligned();
            if h == target {
                SymCleanup(h);
                ctx.cast::<HANDLE>().write_unaligned(std::ptr::null_mut());
                return FALSE;
            }
            TRUE
        }
        unsafe {
            let mut process = 0x2bdf_0124usize as HANDLE;
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            assert_eq!(SymEnumProcesses(null(), std::ptr::null_mut()), FALSE);
            assert_eq!(
                SymEnumProcesses(1usize as *const c_void, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let call: unsafe extern "win64" fn(*const c_void, *mut c_void) -> BOOL =
                SymEnumProcesses;
            assert_eq!(
                crate::lookup("dbghelp.dll", "SymEnumProcesses"),
                Some(call as *const ())
            );
            assert_eq!(
                call(visit as *const c_void, addr_of_mut!(process).cast()),
                TRUE
            );
            assert!(process.is_null());
        }
    }
}
