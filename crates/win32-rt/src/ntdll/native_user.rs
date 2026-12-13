//! USER procedure tables and callback return for the process's Win64 client.
//! Table layout, reset semantics and disabled SQM results from Wine 12.0-rc2
//! include/ntuser.h, dlls/ntdll/{rtl,misc,unix/signal_x86_64}.c and tests/rtl.c.
//! Copyright 1996-1998, 2010 Marcus Meissner, 1999 Alex Korobka, 2003 Thomas Mertes,
//! 2025 Zhiyi Zhang for CodeWeavers, 2000 Juergen Schmied,
//! 1999, 2005 Alexandre Julliard and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED, STATUS_SUCCESS,
};
use crate::{
    kernel32::memory::inaccessible,
    thread::defer_lock,
    types::{BOOL, GUID, HANDLE, HWND, INVALID_HANDLE_VALUE, NTSTATUS},
    user32::{self, TypedWndProc, LPARAM, LRESULT, WPARAM},
};
use std::{
    ffi::c_void,
    mem::size_of,
    sync::{Mutex, OnceLock},
};

const STATUS_NO_CALLBACK_ACTIVE: NTSTATUS = 0xc000_0258u32 as i32;

// Guest window procedures run as ordinary calls. There is no kernel callback
// frame to pop, even when a user-mode window procedure is on the stack.
pub unsafe extern "win64" fn NtCallbackReturn(
    _result: *mut c_void,
    _length: u32,
    _status: NTSTATUS,
) -> NTSTATUS {
    STATUS_NO_CALLBACK_ACTIVE
}

// No guest SQM opt-in, recording, session handle allocation or transmission.
// The three void setters intentionally discard counters without logging their values.
pub unsafe extern "win64" fn WinSqmIsOptedIn() -> BOOL {
    0
}

pub unsafe extern "win64" fn WinSqmStartSession(
    _guid: *const GUID,
    _id: u32,
    _flags: u32,
) -> HANDLE {
    INVALID_HANDLE_VALUE
}

pub unsafe extern "win64" fn WinSqmEndSession(_session: HANDLE) -> NTSTATUS {
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn WinSqmIncrementDWORD(_id: u32, _counter: u32, _delta: u32) {}
pub unsafe extern "win64" fn WinSqmSetIfMaxDWORD(_id: u32, _counter: u32, _value: u32) {}
pub unsafe extern "win64" fn WinSqmSetDWORD(_session: HANDLE, _counter: u32, _value: u32) {}

const PROCS: usize = 17;
const WORKERS: usize = 11;

#[repr(C)]
#[derive(Default)]
struct Tables {
    ansi: [usize; PROCS],
    wide: [usize; PROCS],
    workers: [usize; WORKERS],
}

enum Clients {
    Builtin,
    Reset,
    Custom(Box<Tables>),
}

// user32 is a built-in module, so the initial table is already installed.
static CLIENTS: Mutex<Clients> = Mutex::new(Clients::Builtin);
struct Published {
    // Keep the dispatch allowlist separate from the public pointer cells.
    public: Box<Tables>,
    typed: Vec<(usize, TypedWndProc)>,
}

static ROUTES: OnceLock<Published> = OnceLock::new();

fn size_ok(bytes: u32, capacity: usize) -> bool {
    let n = bytes as usize;
    n % size_of::<usize>() == 0 && n <= capacity * size_of::<usize>()
}

pub unsafe extern "win64" fn RtlInitializeNtUserPfn(
    ansi: *const usize,
    ansi_size: u32,
    wide: *const usize,
    wide_size: u32,
    workers: *const usize,
    workers_size: u32,
) -> NTSTATUS {
    if !size_ok(ansi_size, PROCS)
        || !size_ok(wide_size, PROCS)
        || !size_ok(workers_size, WORKERS)
        || !matches!(*defer_lock(&CLIENTS), Clients::Reset)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let mut copy = Box::<Tables>::default();
    for (ptr, size, dst) in [
        (ansi, ansi_size, copy.ansi.as_mut_ptr()),
        (wide, wide_size, copy.wide.as_mut_ptr()),
        (workers, workers_size, copy.workers.as_mut_ptr()),
    ] {
        if size == 0 {
            continue;
        }
        if inaccessible(ptr as usize, size as usize, false).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), dst.cast::<u8>(), size as usize);
    }
    let mut clients = defer_lock(&CLIENTS);
    if !matches!(*clients, Clients::Reset) {
        return STATUS_INVALID_PARAMETER;
    }
    *clients = Clients::Custom(copy);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlResetNtUserPfn() -> NTSTATUS {
    let mut clients = defer_lock(&CLIENTS);
    if matches!(*clients, Clients::Reset) {
        return STATUS_INVALID_PARAMETER;
    }
    *clients = Clients::Reset;
    STATUS_SUCCESS
}

unsafe extern "win64" fn route<const WIDE: bool, const I: usize>(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // The callback may reset its own table or synchronously enter another window.
    let custom = match &*defer_lock(&CLIENTS) {
        Clients::Reset => return 0,
        Clients::Custom(table) => Some(if WIDE { table.wide[I] } else { table.ansi[I] }),
        Clients::Builtin => None,
    };
    let target = match custom {
        // Reinstalling a dispatch table as its own destination would loop forever.
        Some(p) if p == 0 || typed_client_proc(p).is_some() => return 0,
        Some(p) => p,
        None => match I {
            4 if WIDE => user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            4 => user32::WNDPROC_HANDLE_DEF_WINDOW_A,
            7 => user32::WNDPROC_HANDLE_BUTTON,
            10 if WIDE => user32::WNDPROC_HANDLE_DEF_DLG_W,
            10 => user32::WNDPROC_HANDLE_DEF_DLG_A,
            11 => user32::WNDPROC_HANDLE_EDIT,
            14 => user32::WNDPROC_HANDLE_STATIC,
            _ => user32::WNDPROC_HANDLE_DEFAULT_CTRL,
        },
    };
    user32::dispatch_wndproc(target, hwnd, msg, wp, lp)
}

pub unsafe extern "win64" fn NtdllDefWindowProc_A(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    route::<false, 4>(hwnd, msg, wp, lp)
}

pub unsafe extern "win64" fn NtdllDefWindowProc_W(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    route::<true, 4>(hwnd, msg, wp, lp)
}

pub unsafe extern "win64" fn NtdllDialogWndProc_A(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    route::<false, 10>(hwnd, msg, wp, lp)
}

pub unsafe extern "win64" fn NtdllDialogWndProc_W(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    route::<true, 10>(hwnd, msg, wp, lp)
}

fn client_procs<const WIDE: bool>() -> [Option<TypedWndProc>; PROCS] {
    [
        Some(route::<WIDE, 0>),
        Some(route::<WIDE, 1>),
        Some(route::<WIDE, 2>),
        Some(route::<WIDE, 3>),
        Some(if WIDE {
            NtdllDefWindowProc_W
        } else {
            NtdllDefWindowProc_A
        }),
        Some(route::<WIDE, 5>),
        None,
        Some(route::<WIDE, 7>),
        Some(route::<WIDE, 8>),
        Some(route::<WIDE, 9>),
        Some(if WIDE {
            NtdllDialogWndProc_W
        } else {
            NtdllDialogWndProc_A
        }),
        Some(route::<WIDE, 11>),
        Some(route::<WIDE, 12>),
        Some(route::<WIDE, 13>),
        Some(route::<WIDE, 14>),
        Some(route::<WIDE, 15>),
        Some(route::<WIDE, 16>),
    ]
}

// Use the PE address for the four public procedures. Other entries have
// no exported name, so register just these internal thunks with VA_DISPATCH.
fn publish() -> Published {
    let mut public = Box::<Tables>::default();
    let mut typed = Vec::with_capacity(2 * (PROCS - 1));
    let module = crate::try_loader().and_then(|loader| {
        loader
            .get_module_handle(Some("ntdll.dll"))
            .map(|h| (loader, h))
    });
    for (slots, functions, window, dialog) in [
        (
            &mut public.ansi,
            client_procs::<false>(),
            "NtdllDefWindowProc_A",
            "NtdllDialogWndProc_A",
        ),
        (
            &mut public.wide,
            client_procs::<true>(),
            "NtdllDefWindowProc_W",
            "NtdllDialogWndProc_W",
        ),
    ] {
        for (i, function) in functions.into_iter().enumerate() {
            let Some(f) = function else { continue };
            let pe = module.and_then(|(loader, h)| {
                let name = match i {
                    4 => window,
                    10 => dialog,
                    _ => return None,
                };
                loader.get_proc_address(h, crate::ProcName::Name(name))
            });
            let addr = pe.filter(|&addr| addr != 0).unwrap_or(f as usize);
            slots[i] = addr;
            typed.push((addr, f));
        }
    }
    Published { public, typed }
}

pub(crate) fn typed_client_proc(addr: usize) -> Option<TypedWndProc> {
    ROUTES
        .get()?
        .typed
        .iter()
        .find_map(|&(va, f)| (addr == va).then_some(f))
}

pub unsafe extern "win64" fn RtlRetrieveNtUserPfn(
    ansi: *mut *const usize,
    wide: *mut *const usize,
    workers: *mut *const usize,
) -> NTSTATUS {
    if matches!(*defer_lock(&CLIENTS), Clients::Reset) {
        return STATUS_INVALID_PARAMETER;
    }
    if [ansi, wide, workers]
        .iter()
        .any(|&dst| inaccessible(dst as usize, size_of::<usize>(), true).is_some())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let published = ROUTES.get_or_init(publish);
    for &(va, f) in &published.typed {
        if va == f as usize {
            crate::register_native_va(va as u64, va);
        }
    }
    ansi.write_unaligned(published.public.ansi.as_ptr());
    wide.write_unaligned(published.public.wide.as_ptr());
    workers.write_unaligned(published.public.workers.as_ptr());
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn no_kernel_callback_or_usage_session_is_active() {
        unsafe {
            assert_eq!(
                NtCallbackReturn(1 as _, u32::MAX, 123),
                STATUS_NO_CALLBACK_ACTIVE
            );
            assert_eq!(WinSqmIsOptedIn(), 0);
            let h = WinSqmStartSession(null(), 1, 2);
            assert_eq!(h, INVALID_HANDLE_VALUE);
            WinSqmSetDWORD(h, 7, 9);
            WinSqmSetIfMaxDWORD(1, 7, 8);
            WinSqmIncrementDWORD(1, 7, 1);
            assert_eq!(WinSqmEndSession(h), STATUS_NOT_IMPLEMENTED);
            assert_eq!(WinSqmIsOptedIn(), 0);
        }
    }

    #[test]
    fn client_tables_are_stable_indirect_and_reject_partial_initialization() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                *defer_lock(&CLIENTS) = Clients::Builtin;
            }
        }
        let _restore = Restore;
        unsafe {
            let mut unaligned = [0x55_u8; 10];
            let a = unaligned.as_mut_ptr().add(1).cast::<*const usize>();
            let mut w = null();
            let mut workers = null();
            assert_eq!(
                RtlRetrieveNtUserPfn(a, &mut w, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(unaligned, [0x55; 10]);
            assert!(w.is_null());
            assert_eq!(
                RtlRetrieveNtUserPfn(a, &mut w, &mut workers),
                STATUS_SUCCESS
            );
            assert_eq!((unaligned[0], unaligned[9]), (0x55, 0x55));
            let orig = a.read_unaligned();
            let snapshot = orig.cast::<[usize; PROCS]>().read_unaligned();
            assert_eq!(w as usize - orig as usize, PROCS * 8);
            assert_eq!(workers as usize - w as usize, PROCS * 8);
            assert_eq!(snapshot[6], 0);
            for addr in snapshot.into_iter().filter(|addr| *addr != 0) {
                assert!(typed_client_proc(addr).is_some());
            }
            let init = RtlInitializeNtUserPfn;
            assert_eq!(
                init(null(), 0, null(), 0, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlResetNtUserPfn(), STATUS_SUCCESS);
            assert_eq!(RtlResetNtUserPfn(), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlRetrieveNtUserPfn(a, &mut w, &mut workers),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                init(null(), 1, null(), 0, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                init(null(), 0, null(), 144, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                init(null(), 0, null(), 0, null(), 96),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                init(orig, 136, usize::MAX as _, 8, null(), 0),
                STATUS_ACCESS_VIOLATION
            );
            let mut slots = [0u8; PROCS * 8 + 1];
            let input = slots.as_mut_ptr().add(1).cast::<usize>();
            input
                .add(4)
                .write_unaligned(user32::WNDPROC_HANDLE_DEF_WINDOW_W);
            assert_eq!(init(input, 40, null(), 0, orig, 88), STATUS_SUCCESS);
            input.add(4).write_unaligned(0);
            {
                let clients = defer_lock(&CLIENTS);
                let Clients::Custom(table) = &*clients else {
                    panic!("no copied slots")
                };
                assert_eq!(table.ansi[4], user32::WNDPROC_HANDLE_DEF_WINDOW_W);
                assert_eq!(table.ansi[5], 0);
                assert_eq!(table.workers, snapshot[..WORKERS]);
            }
            assert_eq!(
                RtlRetrieveNtUserPfn(a, &mut w, &mut workers),
                STATUS_SUCCESS
            );
            assert_eq!(orig, a.read_unaligned());
            assert_eq!(snapshot, orig.cast::<[usize; PROCS]>().read_unaligned());
            assert_eq!(
                workers.cast::<[usize; WORKERS]>().read_unaligned(),
                [0; WORKERS]
            );
            assert_eq!(NtdllDialogWndProc_W(null_mut(), 0, 0, 0), 0);
        }
    }
}
