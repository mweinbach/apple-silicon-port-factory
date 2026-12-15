//! Guest-local Win64 TSF event-state syscall and end-to-end current-thread
//! focus-event consumer (`win32u::tsf295`).
//!
//! # Implemented exports (3 Wine 12 exports)
//! - `win32u!NtUserSetTSFEventState(dw_flags: u32) -> BOOL`:
//!   Stores raw `dw_flags` in the calling thread's TSF event-state slot (without
//!   masking on write), preserves `LastError`, and returns `TRUE`.
//! - `user32!#2634` (`-noname` `SetTSFEventState`):
//!   Direct tail-jump alias to `win32u!NtUserSetTSFEventState`.
//! - `imm32!CtfImmNotify(msg: u32, wparam: usize, lparam: isize) -> BOOL`:
//!   Forwards to the internal `tf_notify` consumer (kept internal rather than
//!   exported from `msctf.dll` because `TF_Notify` is not Wine-declared):
//!   validates `IsThreadTSFEventAware(msg)` against the calling thread's
//!   `dwTSFEventState`, performs checked unaligned reads of the Win64 40-byte
//!   `NOTIFYSTRUCT` at `lparam`, validates current-thread ownership, and drives
//!   activated `ITfThreadMgr` focus transitions (`0x80000002` focus received ->
//!   associated `ITfDocumentMgr`, `0x80000003` focus lost -> `NULL`) delivering
//!   real `ITfThreadMgrEventSink::OnSetFocus` notifications.
//!
//! # Primary factual ABI & consumer evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `_SetTSFEventState` (`0x12a5c0`, dispatched via `apfnSimpleCall` /
//!     `NtUserCallOneParam`): stores raw `ecx` at `gptiCurrent->pcti + 0x10`
//!     and returns `1` (`TRUE`).
//!   - `TSFRangeFromEvent` (`0x658c`, cold tail `0x160ec8`),
//!     `xxxDoLocalTSFWork` (`0x6328`), `xxxProcessTSFEvent` (`0x64c4`),
//!     `xxxCallTSFNotifyHook` (`0x65fc`), `fnHkINLPNOTIFYSTRUCT` (`0x6660`).
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb` &
//!   `win32u.dll` (`10.0.22000` syscall `0x1562`, `10.0.22621` syscall `0x1561`):
//!   - `NtUserSetTSFEventState` (`0x200590`): enters user crit, stores raw `ecx`
//!     at `gptiCurrent->pcti + 0x18`, leaves crit, returns `1` (`TRUE`).
//!   - `TSFRangeFromEvent` (`0x1e7398`), `xxxDoLocalTSFWork` (`0x1e7528`),
//!     `xxxProcessTSFEvent` (`0x1e7708`), `xxxCallTSFNotifyHook` (`0x1e7414`).
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb` &
//!   `win32u.dll` (syscall `0x156e`):
//!   - `NtUserSetTSFEventState` (`0x2a68d0`): enters user crit, stores raw `ecx`
//!     at `PtiCurrent()->pcti + 0x18`, leaves crit, returns `1` (`TRUE`).
//!   - `TSFRangeFromEvent` (`0x1bb274`), `xxxDoLocalTSFWork` (`0x26a130`),
//!     `xxxProcessTSFEvent` (`0xcff2c`), `xxxCallTSFNotifyHook` (`0x29777c`),
//!     `fnHkINLPNOTIFYSTRUCT` (`0x2c1480`).
//!   - Focus event emitters: `zzzInputFocusReceivedWindowEvent` (`0xcfe88`)
//!     emits `0x80000002`, `zzzInputFocusLostWindowEvent` (`0xf70c4`) emits
//!     `0x80000003`.
//! - Retail `user32.dll` (`10.0.26100.712` & `10.0.28000.1516`) + `user32.pdb`:
//!   - Ordinal `#2634` (`SetTSFEventState`, `0x979f0` / `0x9d900`): direct
//!     tail-jump `jmp *__imp_win32u.dll!NtUserSetTSFEventState`.
//!   - `TSFRangeFromEvent` (`0x94078`), `IsThreadTSFEventAware` (`0x94110`),
//!     `MakeThreadTSFEventAware` (`0x94190`), `RemoveThreadTSFEventAwareness`
//!     (`0x941f0`): valid mask `0x1703` (`local 0x1700 | global 0x0003`),
//!     invalid mask `0xFFFFE8FC` (any invalid bit in `dwTSFEventState` disables
//!     awareness).
//!   - `__fnHkINLPNOTIFYSTRUCT` (`0x29580`) -> `CallHookWithSEH` (`0x2a430`) ->
//!     `CtfHookProcWorker` (`0x57530`, gated on `gpsi & 0x4` Cicero-enabled) ->
//!     `imm32!CtfImmNotify`.
//! - Retail `imm32.dll` (`10.0.26100.1150`):
//!   - `CtfImmNotify` (`0x9390`): direct delay-load tail-jump to
//!     `msctf!TF_Notify`.
//! - Retail `msctf.dll` (`10.0.26100.863`):
//!   - `TF_Notify` (`0x29d00`, WinEvent branch `0x2ac70..0x2acc0`): checks
//!     `IsThreadTSFEventAware(msg)`, reads Win64 `NOTIFYSTRUCT` (`+0x00 hwnd`,
//!     `+0x08 idThread`, `+0x10 idObject`, `+0x18 idChild`, `+0x20 dwEventTime`),
//!     dispatches to thread TSF WinEvent sinks (`CThreadInputMgr::OnSysWinEvent`
//!     `0x5cef3`/`0x5cf5f`: `0x80000002` syncs associated focus, `0x80000003`
//!     clears focus), and returns `FALSE` (`0`).
//!   - `CThreadInputMgr` activation (`0x2c300..0x2c626`): maps
//!     `0x80000002..=0x80000005` via `TSFRangeFromEvent` to `0x1200` and calls
//!     `MakeThreadTSFEventAware(0x1200)`.
//!
//! # Scope and lock ordering
//! Strictly guest-local and current-thread: no speculative TEB writes, no
//! cross-thread or cross-process hooks. `TSF_EVENT_STATES` is never held across
//! `user32::window`, `user32::input`, `imm32`, `msctf`, or guest callbacks.

use crate::kernel32::time::GetTickCount;
use crate::misc::imm32::CtfImmIsCiceroEnabled;
use crate::teb;
use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::{guest, input, window};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Retail `TSFRangeFromEvent` bitmask constants (`win32kfull.sys` 19041/22000/26100,
/// `user32.dll`, `msctf.dll`).
const TSF_RANGE_GLOBAL_0: u32 = 0x0001;
const TSF_RANGE_GLOBAL_1: u32 = 0x0002;
const TSF_RANGE_LOCAL_0: u32 = 0x0100;
const TSF_RANGE_LOCAL_FOCUS: u32 = 0x0200;
const TSF_RANGE_LOCAL_2: u32 = 0x0400;
const TSF_RANGE_LOCAL_MODAL: u32 = 0x1000;

const TSF_LOCAL_MASK: u32 =
    TSF_RANGE_LOCAL_0 | TSF_RANGE_LOCAL_FOCUS | TSF_RANGE_LOCAL_2 | TSF_RANGE_LOCAL_MODAL;
const TSF_GLOBAL_MASK: u32 = TSF_RANGE_GLOBAL_0 | TSF_RANGE_GLOBAL_1;
const TSF_VALID_MASK: u32 = TSF_LOCAL_MASK | TSF_GLOBAL_MASK; // 0x1703
const TSF_INVALID_MASK: u32 = !TSF_VALID_MASK; // 0xFFFF_E8FC

/// Retail `msctf!CThreadInputMgr` activation mask (`0x80000002..=0x80000005` -> `0x1200`).
pub(crate) const TSF_THREAD_MGR_ACTIVE_MASK: u32 =
    TSF_RANGE_LOCAL_FOCUS | TSF_RANGE_LOCAL_MODAL;

/// Retail private TSF focus WinEvent IDs (`win32kfull!zzzInputFocusReceivedWindowEvent`,
/// `win32kfull!zzzInputFocusLostWindowEvent`, `msctf!CThreadInputMgr::OnSysWinEvent`).
const EVENT_TSF_FOCUS_RECEIVED: u32 = 0x8000_0002;
const EVENT_TSF_FOCUS_LOST: u32 = 0x8000_0003;

/// Win64 `NOTIFYSTRUCT` wire size (`0x28`) and highest read span (`+0x20..+0x24`)
/// marshaled by `win32kfull!fnHkINLPNOTIFYSTRUCT` and read by `msctf!TF_Notify`.
const TSF_NOTIFY_WIRE_LEN: usize = 0x28;
const TSF_NOTIFY_MIN_LEN: usize = 0x24;

/// Bounded reentrancy depth for `TF_Notify` -> `OnSetFocus` callbacks.
const MAX_TSF_NOTIFY_DEPTH: u32 = 8;

struct ParsedNotify {
    hwnd: usize,
    id_thread: u32,
}

fn tsf_event_states() -> &'static Mutex<HashMap<u32, u32>> {
    static STATES: OnceLock<Mutex<HashMap<u32, u32>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    static NOTIFY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct NotifyDepthGuard;

impl NotifyDepthGuard {
    fn enter() -> Option<Self> {
        let depth = NOTIFY_DEPTH.get();
        if depth >= MAX_TSF_NOTIFY_DEPTH {
            return None;
        }
        NOTIFY_DEPTH.set(depth + 1);
        Some(Self)
    }
}

impl Drop for NotifyDepthGuard {
    fn drop(&mut self) {
        let depth = NOTIFY_DEPTH.get();
        NOTIFY_DEPTH.set(depth.saturating_sub(1));
    }
}

fn thread_tsf_event_state(tid: u32) -> u32 {
    tsf_event_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .copied()
        .unwrap_or(0)
}

fn set_thread_tsf_event_state(tid: u32, dw_flags: u32) {
    let mut map = tsf_event_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if dw_flags == 0 {
        map.remove(&tid);
    } else {
        map.insert(tid, dw_flags);
    }
}

/// Exact retail `TSFRangeFromEvent(DWORD event, TSFLocality locality)` verified
/// identically across `win32kfull.sys` (19041/22000/26100), `user32.dll`, and
/// `msctf.dll`.
fn tsf_range_from_event(event: u32, global: bool) -> u32 {
    if !global {
        match event {
            0x7FFF_FF00..=0x7FFF_FF01 => TSF_RANGE_LOCAL_2,
            0x8000_0000..=0x8000_0001 => TSF_RANGE_LOCAL_0,
            0x8000_0002..=0x8000_0003 => TSF_RANGE_LOCAL_FOCUS,
            0x8000_0004..=0x8000_0005 => TSF_RANGE_LOCAL_MODAL,
            _ => 0,
        }
    } else {
        match event {
            0x7FFF_FF10 => TSF_RANGE_GLOBAL_0,
            0x7FFF_FF11..=0x7FFF_FF12 => TSF_RANGE_GLOBAL_1,
            _ => 0,
        }
    }
}

/// Exact retail `user32!IsThreadTSFEventAware(DWORD event)` (`0x94110`).
///
/// Any invalid bit (`state & 0xFFFF_E8FC != 0`) disables TSF event awareness
/// for the thread even if valid bits are also set.
fn is_thread_tsf_event_aware(event: u32) -> bool {
    let state = thread_tsf_event_state(teb::thread_id());
    if state == 0 || (state & TSF_INVALID_MASK) != 0 {
        return false;
    }
    let range = tsf_range_from_event(event, false) | tsf_range_from_event(event, true);
    (state & range & TSF_VALID_MASK) != 0
}

/// Exact retail `user32!MakeThreadTSFEventAware(DWORD dwFlags)` (`0x94190`).
pub(crate) fn make_thread_tsf_event_aware(bits: u32) {
    if bits == 0 || (bits & TSF_INVALID_MASK) != 0 {
        return;
    }
    let tid = teb::thread_id();
    let mut map = tsf_event_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur = map.get(&tid).copied().unwrap_or(0);
    let next = if cur == 0 || (cur & TSF_INVALID_MASK) != 0 {
        bits
    } else {
        let merged = cur | bits;
        if merged == cur {
            return;
        }
        merged
    };
    map.insert(tid, next);
}

/// Clears `bits` from `tid`'s TSF event-state slot (used by `ThreadMgrObj`
/// deactivation and final-release teardown).
pub(crate) fn remove_thread_tsf_event_awareness_for(tid: u32, bits: u32) {
    if bits == 0 || (bits & TSF_INVALID_MASK) != 0 {
        return;
    }
    let mut map = tsf_event_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cur = map.get(&tid).copied().unwrap_or(0);
    let remaining = cur & !bits;
    if remaining == 0 || (remaining & TSF_INVALID_MASK) != 0 {
        map.remove(&tid);
    } else {
        map.insert(tid, remaining);
    }
}

/// Clears the calling/exiting thread's TSF event state on thread teardown
/// (wired into `user32::message::retire_thread_queue`).
pub(crate) fn retire_tsf_thread(tid: u32) {
    tsf_event_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&tid);
}

/// Encodes a Win64 40-byte `NOTIFYSTRUCT` matching `win32kfull!fnHkINLPNOTIFYSTRUCT`.
fn encode_notify_struct(
    hwnd: usize,
    id_thread: u32,
    id_object: i32,
    id_child: i32,
    dw_event_time: u32,
) -> [u8; TSF_NOTIFY_WIRE_LEN] {
    let mut buf = [0u8; TSF_NOTIFY_WIRE_LEN];
    buf[0x00..0x08].copy_from_slice(&(hwnd as u64).to_le_bytes());
    buf[0x08..0x0c].copy_from_slice(&id_thread.to_le_bytes());
    buf[0x10..0x18].copy_from_slice(&(id_object as i64).to_le_bytes());
    buf[0x18..0x20].copy_from_slice(&(id_child as i64).to_le_bytes());
    buf[0x20..0x24].copy_from_slice(&dw_event_time.to_le_bytes());
    buf
}

/// Checked unaligned read of a guest `NOTIFYSTRUCT` buffer (`lParam` of
/// `CtfImmNotify` / `TF_Notify`). Never assumes natural alignment.
unsafe fn read_notify_struct(lparam: isize) -> Option<ParsedNotify> {
    let addr = lparam as usize;
    if addr == 0 || !guest::valid(addr, TSF_NOTIFY_MIN_LEN, false) {
        return None;
    }
    let base = addr as *const u8;
    let hwnd = base.add(0x00).cast::<u64>().read_unaligned() as usize;
    let id_thread = base.add(0x08).cast::<u32>().read_unaligned();
    let _id_object = base.add(0x10).cast::<i64>().read_unaligned();
    let _id_child = base.add(0x18).cast::<i64>().read_unaligned();
    let _dw_event_time = base.add(0x20).cast::<u32>().read_unaligned();
    Some(ParsedNotify { hwnd, id_thread })
}

/// Dispatches a current-thread local TSF WinEvent through the verified
/// `win32kfull!xxxDoLocalTSFWork` -> `xxxCallTSFNotifyHook` ->
/// `user32!CtfHookProcWorker` -> `imm32!CtfImmNotify` -> `msctf!TF_Notify`
/// chain.
unsafe fn dispatch_local_tsf_event(event: u32, hwnd: usize, id_object: i32, id_child: i32) {
    if CtfImmIsCiceroEnabled() == FALSE {
        return;
    }
    let tid = teb::thread_id();
    let state = thread_tsf_event_state(tid);
    if state == 0 || (state & TSF_INVALID_MASK) != 0 {
        return;
    }
    let matched = state & tsf_range_from_event(event, false);
    if (matched & TSF_LOCAL_MASK) == 0 {
        return;
    }
    let notify = encode_notify_struct(hwnd, tid, id_object, id_child, GetTickCount());
    let _ = CtfImmNotify(event, 0, notify.as_ptr() as isize);
}

/// Focus-transition producer hook called from `user32::input::set_focus` after
/// `WM_KILLFOCUS` and `WM_SETFOCUS`.
///
/// Revalidates live focus, window ownership, Cicero enablement, and live
/// `dwTSFEventState` after guest `WndProc` callbacks before emitting
/// `EVENT_TSF_FOCUS_RECEIVED` (`0x80000002`) or `EVENT_TSF_FOCUS_LOST`
/// (`0x80000003`).
pub(crate) unsafe fn on_focus_changed(old_hwnd: usize, new_hwnd: usize) {
    // Callback revalidation: WM_KILLFOCUS / WM_SETFOCUS may have redirected
    // focus or destroyed the target window.
    if input::GetFocus() as usize != new_hwnd {
        return;
    }
    let tid = teb::thread_id();
    if new_hwnd != 0 {
        if !window::get(new_hwnd).is_some_and(|w| w.tid == tid) {
            return;
        }
        dispatch_local_tsf_event(EVENT_TSF_FOCUS_RECEIVED, new_hwnd, 0, 0);
    } else if old_hwnd != 0 {
        if window::get(old_hwnd).is_some_and(|w| w.tid != tid) {
            return;
        }
        dispatch_local_tsf_event(EVENT_TSF_FOCUS_LOST, old_hwnd, 0, 0);
    }
}

/// Sets the calling thread's raw TSF event-state mask
/// (`win32kfull!_SetTSFEventState` 19041 `0x12a5c0`,
/// `win32kfull!NtUserSetTSFEventState` 22000 `0x200590` / 26100 `0x2a68d0`,
/// `user32!#2634` `SetTSFEventState`).
///
/// Always stores the raw 32-bit value, preserves `LastError`, and returns `TRUE`.
pub unsafe extern "win64" fn NtUserSetTSFEventState(dw_flags: u32) -> BOOL {
    set_thread_tsf_event_state(teb::thread_id(), dw_flags);
    TRUE
}

/// `imm32!CtfImmNotify(msg, wParam, lParam) -> BOOL` (`10.0.26100.1150`
/// `0x9390`): forwards to the internal TSF notify consumer.
pub unsafe extern "win64" fn CtfImmNotify(msg: u32, wparam: usize, lparam: isize) -> BOOL {
    tf_notify(msg, wparam, lparam)
}

/// Internal TSF notify consumer matching retail `msctf!TF_Notify`
/// (`10.0.26100.863` `0x29d00`, WinEvent branch `0x2ac70..0x2acc0`).
///
/// Kept internal (not exported from `msctf.dll`, as `TF_Notify` is not
/// Wine-declared). Consumes current-thread TSF focus WinEvents (`0x80000002`
/// received, `0x80000003` lost) when the calling thread is TSF-event-aware for
/// `msg` and has an activated `ITfThreadMgr`, returning `FALSE` (`0`).
unsafe fn tf_notify(msg: u32, _wparam: usize, lparam: isize) -> BOOL {
    // Retail HIWORD hook classes (WH_KEYBOARD=2, WH_GETMESSAGE=3, WH_CBT=5,
    // WH_MOUSE=7, internal 0x000F) do not use the TSF WinEvent NOTIFYSTRUCT path.
    match msg >> 16 {
        2 | 3 | 5 | 7 | 0x000F => return FALSE,
        _ => {}
    }

    if !is_thread_tsf_event_aware(msg) {
        return FALSE;
    }

    let Some(notify) = read_notify_struct(lparam) else {
        return FALSE;
    };

    let tid = teb::thread_id();
    if notify.id_thread != 0 && notify.id_thread != tid {
        return FALSE;
    }

    let Some(_depth_guard) = NotifyDepthGuard::enter() else {
        return FALSE;
    };

    match msg {
        EVENT_TSF_FOCUS_RECEIVED => {
            let hwnd = notify.hwnd;
            if hwnd != 0 && window::get(hwnd).is_some_and(|w| w.tid == tid) {
                // Revalidate awareness before invoking ThreadMgr focus transition.
                if is_thread_tsf_event_aware(msg) {
                    crate::misc::msctf::apply_tsf_focus_event(hwnd, true);
                }
            }
        }
        EVENT_TSF_FOCUS_LOST => {
            let hwnd = notify.hwnd;
            let foreign = hwnd != 0 && window::get(hwnd).is_some_and(|w| w.tid != tid);
            if !foreign && is_thread_tsf_event_aware(msg) {
                crate::misc::msctf::apply_tsf_focus_event(hwnd, false);
            }
        }
        _ => {}
    }

    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, Guid, IID_IUnknown};
    use crate::misc::msctf::TF_CreateThreadMgr;
    use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, HWND, LPCWSTR, S_OK};
    use crate::user32::{
        class, cursor, defproc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, WPARAM,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const IID_ITFSOURCE: Guid =
        Guid::new(0x4EA48A35, 0x60AE, 0x446F, [0x8F, 0xD6, 0xE6, 0xA8, 0xD8, 0x24, 0x59, 0xF7]);
    const IID_ITFTHREADMGREVENTSINK: Guid =
        Guid::new(0xAA80E80E, 0x2021, 0x11D2, [0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E]);

    #[repr(C)]
    #[allow(dead_code)]
    struct TestThreadMgrExVtbl {
        qi: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        activate: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT,
        deactivate: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
        create_document_mgr: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        enum_document_mgrs: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        get_focus: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        set_focus: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT,
        associate_focus: unsafe extern "win64" fn(
            *mut c_void,
            HWND,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT,
        is_thread_focus: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT,
        get_function_provider: unsafe extern "win64" fn(
            *mut c_void,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT,
        enum_function_providers: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        get_global_compartment: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        activate_ex: unsafe extern "win64" fn(*mut c_void, *mut u32, u32) -> HRESULT,
        get_active_flags: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT,
    }
    const _: () =
        assert!(std::mem::size_of::<TestThreadMgrExVtbl>() == 16 * std::mem::size_of::<usize>());

    #[repr(C)]
    #[allow(dead_code)]
    struct TestSourceVtbl {
        qi: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
        release: unsafe extern "win64" fn(*mut c_void) -> u32,
        advise_sink: unsafe extern "win64" fn(
            *mut c_void,
            *const u8,
            *mut c_void,
            *mut u32,
        ) -> HRESULT,
        unadvise_sink: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct FocusSinkVtbl {
        qi: unsafe extern "win64" fn(*mut FocusSink, *const u8, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut FocusSink) -> u32,
        release: unsafe extern "win64" fn(*mut FocusSink) -> u32,
        on_init_doc: unsafe extern "win64" fn(*mut FocusSink, u64) -> HRESULT,
        on_uninit_doc: unsafe extern "win64" fn(*mut FocusSink, u64) -> HRESULT,
        on_set_focus: unsafe extern "win64" fn(*mut FocusSink, u64, u64) -> HRESULT,
        on_push_ctx: unsafe extern "win64" fn(*mut FocusSink, u64) -> HRESULT,
        on_pop_ctx: unsafe extern "win64" fn(*mut FocusSink, u64) -> HRESULT,
    }

    #[repr(C)]
    struct FocusSink {
        vtbl: *const FocusSinkVtbl,
        refs: AtomicU32,
        focus_calls: AtomicU32,
        last_focus: AtomicUsize,
        last_prev: AtomicUsize,
    }

    unsafe extern "win64" fn sink_qi(
        this: *mut FocusSink,
        riid: *const u8,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_INVALIDARG;
        }
        let g = riid.cast::<Guid>().read_unaligned();
        if g == IID_IUnknown || g == IID_ITFTHREADMGREVENTSINK {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn sink_add_ref(this: *mut FocusSink) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn sink_release(this: *mut FocusSink) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn sink_noop1(_this: *mut FocusSink, _a1: u64) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn sink_on_set_focus(
        this: *mut FocusSink,
        focus: u64,
        prev: u64,
    ) -> HRESULT {
        let obj = &*this;
        obj.focus_calls.fetch_add(1, Ordering::AcqRel);
        obj.last_focus.store(focus as usize, Ordering::Release);
        obj.last_prev.store(prev as usize, Ordering::Release);
        S_OK
    }

    static FOCUS_SINK_VTBL: FocusSinkVtbl = FocusSinkVtbl {
        qi: sink_qi,
        add_ref: sink_add_ref,
        release: sink_release,
        on_init_doc: sink_noop1,
        on_uninit_doc: sink_noop1,
        on_set_focus: sink_on_set_focus,
        on_push_ctx: sink_noop1,
        on_pop_ctx: sink_noop1,
    };

    static REENT_MODE: AtomicU32 = AtomicU32::new(0);
    static REENT_TRIGGER_HWND: AtomicUsize = AtomicUsize::new(0);
    static REENT_REDIRECT_HWND: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn reent_focus_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::SETFOCUS && hwnd as usize == REENT_TRIGGER_HWND.load(Ordering::Acquire) {
            match REENT_MODE.swap(0, Ordering::AcqRel) {
                1 => {
                    // Clear TSF event state inside WM_SETFOCUS to verify post-callback revalidation.
                    let _ = NtUserSetTSFEventState(0);
                }
                2 => {
                    // Redirect focus to another window inside WM_SETFOCUS.
                    let target = REENT_REDIRECT_HWND.load(Ordering::Acquire) as HWND;
                    if !target.is_null() {
                        let _ = input::SetFocus(target);
                    }
                }
                _ => {}
            }
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_test_class(name: &str, wndproc: usize) -> Vec<u16> {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        cls
    }

    unsafe fn create_test_win(cls: &[u16]) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            10,
            10,
            64,
            64,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn write_unaligned_notify(
        buf: &mut [u8],
        offset: usize,
        hwnd: usize,
        id_thread: u32,
        dw_event_time: u32,
    ) -> isize {
        let encoded = encode_notify_struct(hwnd, id_thread, 0, 0, dw_event_time);
        buf[offset..offset + TSF_NOTIFY_WIRE_LEN].copy_from_slice(&encoded);
        buf.as_ptr().add(offset) as isize
    }

    #[test]
    fn tsf_range_masks_and_awareness_match_retail() {
        assert_eq!(tsf_range_from_event(0x7FFF_FEFF, false), 0);
        assert_eq!(tsf_range_from_event(0x7FFF_FF00, false), TSF_RANGE_LOCAL_2);
        assert_eq!(tsf_range_from_event(0x7FFF_FF01, false), TSF_RANGE_LOCAL_2);
        assert_eq!(tsf_range_from_event(0x7FFF_FF02, false), 0);
        assert_eq!(tsf_range_from_event(0x8000_0000, false), TSF_RANGE_LOCAL_0);
        assert_eq!(tsf_range_from_event(0x8000_0001, false), TSF_RANGE_LOCAL_0);
        assert_eq!(tsf_range_from_event(0x8000_0002, false), TSF_RANGE_LOCAL_FOCUS);
        assert_eq!(tsf_range_from_event(0x8000_0003, false), TSF_RANGE_LOCAL_FOCUS);
        assert_eq!(tsf_range_from_event(0x8000_0004, false), TSF_RANGE_LOCAL_MODAL);
        assert_eq!(tsf_range_from_event(0x8000_0005, false), TSF_RANGE_LOCAL_MODAL);
        assert_eq!(tsf_range_from_event(0x8000_0006, false), 0);
        assert_eq!(tsf_range_from_event(0x0000_8005, false), 0);

        assert_eq!(tsf_range_from_event(0x7FFF_FF0F, true), 0);
        assert_eq!(tsf_range_from_event(0x7FFF_FF10, true), TSF_RANGE_GLOBAL_0);
        assert_eq!(tsf_range_from_event(0x7FFF_FF11, true), TSF_RANGE_GLOBAL_1);
        assert_eq!(tsf_range_from_event(0x7FFF_FF12, true), TSF_RANGE_GLOBAL_1);
        assert_eq!(tsf_range_from_event(0x7FFF_FF13, true), 0);

        std::thread::spawn(|| unsafe {
            let tid = teb::thread_id();
            teb::set_last_error(0x1357_2468);
            assert_eq!(NtUserSetTSFEventState(0), TRUE);
            assert_eq!(teb::last_error(), 0x1357_2468);
            assert!(!is_thread_tsf_event_aware(EVENT_TSF_FOCUS_RECEIVED));

            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS), TRUE);
            assert_eq!(teb::last_error(), 0x1357_2468);
            assert!(is_thread_tsf_event_aware(EVENT_TSF_FOCUS_RECEIVED));
            assert!(is_thread_tsf_event_aware(EVENT_TSF_FOCUS_LOST));
            assert!(!is_thread_tsf_event_aware(0x8000_0000));
            assert!(!is_thread_tsf_event_aware(0x8000_0004));

            // Any invalid bit in 0xFFFF_E8FC disables all event awareness.
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS | 0x0004), TRUE);
            assert_eq!(thread_tsf_event_state(tid), TSF_RANGE_LOCAL_FOCUS | 0x0004);
            assert!(!is_thread_tsf_event_aware(EVENT_TSF_FOCUS_RECEIVED));

            // MakeThreadTSFEventAware replaces corrupted state with valid bits.
            make_thread_tsf_event_aware(TSF_RANGE_LOCAL_FOCUS);
            assert_eq!(thread_tsf_event_state(tid), TSF_RANGE_LOCAL_FOCUS);
            assert!(is_thread_tsf_event_aware(EVENT_TSF_FOCUS_RECEIVED));

            make_thread_tsf_event_aware(TSF_RANGE_GLOBAL_0);
            assert_eq!(
                thread_tsf_event_state(tid),
                TSF_RANGE_LOCAL_FOCUS | TSF_RANGE_GLOBAL_0
            );
            remove_thread_tsf_event_awareness_for(tid, TSF_RANGE_LOCAL_FOCUS);
            assert_eq!(thread_tsf_event_state(tid), TSF_RANGE_GLOBAL_0);
            assert!(!is_thread_tsf_event_aware(EVENT_TSF_FOCUS_RECEIVED));
            assert!(is_thread_tsf_event_aware(0x7FFF_FF10));

            retire_tsf_thread(tid);
            assert_eq!(thread_tsf_event_state(tid), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn tsf_focus_events_drive_thread_mgr_and_revalidate_callbacks() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let proc_h = register_typed_host_wndproc(reent_focus_wndproc);
            let cls = register_test_class("tsf295_focus_cls", proc_h);
            let w1 = create_test_win(&cls);
            let w2 = create_test_win(&cls);
            assert!(!w1.is_null() && !w2.is_null());
            // Associating an already focused HWND fires a separate focus event.
            input::SetFocus(null_mut());
            assert!(input::GetFocus().is_null());

            let mut tm: *mut c_void = null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            let tm_vt = &*(*(tm as *const *const TestThreadMgrExVtbl));

            let mut cid = 0u32;
            let tid = teb::thread_id();
            assert_eq!(thread_tsf_event_state(tid), 0);
            assert_eq!((tm_vt.activate)(tm, &mut cid), S_OK);
            assert_eq!(thread_tsf_event_state(tid), TSF_THREAD_MGR_ACTIVE_MASK);

            // Nested Activate / Deactivate keeps awareness until 1 -> 0.
            let mut cid2 = 0u32;
            assert_eq!((tm_vt.activate)(tm, &mut cid2), S_OK);
            assert_eq!((tm_vt.deactivate)(tm), S_OK);
            assert_eq!(thread_tsf_event_state(tid), TSF_THREAD_MGR_ACTIVE_MASK);

            let mut src: *mut c_void = null_mut();
            assert_eq!(
                (tm_vt.qi)(tm, (&IID_ITFSOURCE as *const Guid).cast(), &mut src),
                S_OK
            );
            let src_vt = &*(*(src as *const *const TestSourceVtbl));
            let mut sink = FocusSink {
                vtbl: &FOCUS_SINK_VTBL,
                refs: AtomicU32::new(1),
                focus_calls: AtomicU32::new(0),
                last_focus: AtomicUsize::new(0),
                last_prev: AtomicUsize::new(0),
            };
            let mut cookie = 0u32;
            assert_eq!(
                (src_vt.advise_sink)(
                    src,
                    (&IID_ITFTHREADMGREVENTSINK as *const Guid).cast(),
                    (&mut sink as *mut FocusSink).cast(),
                    &mut cookie,
                ),
                S_OK
            );

            let mut dm1: *mut c_void = null_mut();
            let mut dm2: *mut c_void = null_mut();
            assert_eq!((tm_vt.create_document_mgr)(tm, &mut dm1), S_OK);
            assert_eq!((tm_vt.create_document_mgr)(tm, &mut dm2), S_OK);

            let mut prev: *mut c_void = null_mut();
            assert_eq!((tm_vt.associate_focus)(tm, w1, dm1, &mut prev), S_OK);
            assert!(prev.is_null());
            assert_eq!((tm_vt.associate_focus)(tm, w2, dm2, &mut prev), S_OK);
            assert!(prev.is_null());

            // 1. Direct CtfImmNotify with unaligned (+1) NOTIFYSTRUCT requires focus bit 0x0200.
            let mut raw_buf = [0u8; 64];
            let lp_w1 = write_unaligned_notify(&mut raw_buf, 1, w1 as usize, teb::thread_id(), 100);
            assert_eq!(NtUserSetTSFEventState(0), TRUE);
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_w1), FALSE);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), 0);

            // Wrong valid mask bit (0x0100) and invalid bit (0x0200 | 0x0004) still suppress.
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_0), TRUE);
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_w1), FALSE);
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS | 0x0004), TRUE);
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_w1), FALSE);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), 0);

            // Enabling 0x0200 delivers the unaligned focus event to ThreadMgr.
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS), TRUE);
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_w1), FALSE);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), 1);
            assert_eq!(sink.last_focus.load(Ordering::Acquire), dm1 as usize);

            // Bogus lParam / foreign tid / bogus HWND do not crash or mutate focus.
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, 0x1000), FALSE);
            let lp_foreign = write_unaligned_notify(
                &mut raw_buf,
                3,
                w2 as usize,
                teb::thread_id().wrapping_add(99),
                101,
            );
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_foreign), FALSE);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), 1);

            // 2. End-to-end SetFocus transitions (through hooked on_focus_changed).
            let _ = input::SetFocus(w2);
            assert_eq!(sink.last_focus.load(Ordering::Acquire), dm2 as usize);

            // Callback revalidation: WM_SETFOCUS clearing TSF state to 0 suppresses delivery.
            let calls_before = sink.focus_calls.load(Ordering::Acquire);
            REENT_TRIGGER_HWND.store(w1 as usize, Ordering::Release);
            REENT_MODE.store(1, Ordering::Release);
            let _ = input::SetFocus(w1);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), calls_before);
            assert_eq!(sink.last_focus.load(Ordering::Acquire), dm2 as usize);

            // Re-enable 0x0200; WM_SETFOCUS redirecting w1 -> w2 leaves focus at dm2.
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS), TRUE);
            let _ = input::SetFocus(null_mut());
            assert_eq!(sink.last_focus.load(Ordering::Acquire), 0);
            REENT_TRIGGER_HWND.store(w1 as usize, Ordering::Release);
            REENT_REDIRECT_HWND.store(w2 as usize, Ordering::Release);
            REENT_MODE.store(2, Ordering::Release);
            let _ = input::SetFocus(w1);
            assert_eq!(input::GetFocus(), w2);
            assert_eq!(sink.last_focus.load(Ordering::Acquire), dm2 as usize);

            // Deactivation (1 -> 0) clears TSF_THREAD_MGR_ACTIVE_MASK while preserving
            // unrelated valid bits, and suppresses direct CtfImmNotify even if re-armed.
            assert_eq!(
                NtUserSetTSFEventState(TSF_THREAD_MGR_ACTIVE_MASK | TSF_RANGE_GLOBAL_0),
                TRUE
            );
            assert_eq!((tm_vt.deactivate)(tm), S_OK);
            assert_eq!(thread_tsf_event_state(tid), TSF_RANGE_GLOBAL_0);
            assert_eq!(NtUserSetTSFEventState(TSF_RANGE_LOCAL_FOCUS), TRUE);
            let calls_after_deact = sink.focus_calls.load(Ordering::Acquire);
            assert_eq!(CtfImmNotify(EVENT_TSF_FOCUS_RECEIVED, 0, lp_w1), FALSE);
            assert_eq!(sink.focus_calls.load(Ordering::Acquire), calls_after_deact);

            // Releasing an activated ThreadMgr without Deactivate clears awareness on teardown.
            assert_eq!(NtUserSetTSFEventState(0), TRUE);
            let mut cid3 = 0u32;
            assert_eq!((tm_vt.activate)(tm, &mut cid3), S_OK);
            assert_eq!(thread_tsf_event_state(tid), TSF_THREAD_MGR_ACTIVE_MASK);

            // Cleanup.
            let _ = input::SetFocus(null_mut());
            assert_eq!((src_vt.unadvise_sink)(src, cookie), S_OK);
            com_call_release(dm2);
            com_call_release(dm1);
            com_call_release(src);
            com_call_release(tm);
            assert_eq!(thread_tsf_event_state(tid), 0);
            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            retire_tsf_thread(tid);
        })
        .join()
        .unwrap();
    }
}
