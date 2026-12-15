//! Apartment-aware COM waits, `IMessageFilter` registration, and
//! `InternalOleModalLoopBlockFn`.
//!
//! Wait loop adapted from Wine 12.0-rc2 `dlls/combase/combase.c` and
//! `dlls/ole32/tests/compobj.c`.
//! Copyright 2005 Juan Lang, 2005-2006 Robert Shearman (for CodeWeavers).
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! # Retail PE + PDB evidence for `InternalOleModalLoopBlockFn`
//! Verified statically via `llvm-objdump -d --x86-asm-syntax=intel` and MSF
//! `S_PUB32` public symbols against retail x64 `combase.dll`:
//! - `10.0.22621.317` (ord `511`, RVA `0x1d6d90`) + matching `combase.pdb`:
//!   `HRESULT WINAPI InternalOleModalLoopBlockFn(void)` reads
//!   `TEB->ReservedForOle` (`gs:[0x30]+0x1758`) -> `pCallCtrl` (`+0xb0`) ->
//!   `pTopCML` (`+0x8`, `CCliModalLoop*`) and calls
//!   `CCliModalLoop::BlockFn(pTopCML, &null_handle, 0, NULL)` (RVA `0x211fc`).
//! - Identical ABI and body in `10.0.10240.16384` (ord `414`, RVA `0x164d50`,
//!   `pTopCML` at `pCallCtrl+0x10`) and `10.0.26100.863` (ord `512`, RVA
//!   `0x1aa180`, `pTopCML` at `pCallCtrl+0x8`).
//! - Active modal loop producer: `CoWaitForMultipleHandles` (RVA `0x8a0f0`)
//!   dispatches Classic STA waits (`(SOleTlsData.dwFlags & 0x40400080) == 0x80`)
//!   via `ThreadTypeSpecific` (`0x8a474`) to `ClassicSTAThreadWaitForHandles`
//!   (`0x1f1b0`), which pushes a stack `CCliModalLoop` (`0x20f84`, `fCoWait=1`,
//!   `_hr=RPC_S_WAITONTIMER`, `_dwTimeout=dwTimeout`) onto `pCallCtrl->pTopCML`,
//!   loops `BlockFn` while `_hr` is `RPC_S_CALLPENDING` or `RPC_S_WAITONTIMER`,
//!   maps `RPC_E_SERVERCALL_RETRYLATER` (`0x8001010a`) back to
//!   `RPC_S_CALLPENDING` (`0x80010115`), and pops + re-posts `WM_QUIT` in
//!   `~CCliModalLoop` (`0x20e50`). Uninitialized/MTA threads use
//!   `DefaultWaitForHandles` (`0x52220`) with no `CCliModalLoop`.
//! - Explicit safety limit: retail `InternalOleModalLoopBlockFn` has no null
//!   checks and dereferences `pTls->pCallCtrl->pTopCML` directly. Out-of-loop,
//!   wrong-apartment, or excessive-recursion calls are rejected defensively
//!   with `E_UNEXPECTED` to prevent null dereferences and recursive hangs.

use super::{
    current_apartment_id, interface::method, ApartmentId, CoGetCurrentLogicalThreadId,
    CO_E_NOT_SUPPORTED, E_UNEXPECTED,
};
use crate::com::{com_call_release, ComPtr, Guid};
use crate::kernel32::memory::{self, inaccessible};
use crate::kernel32::threads::WaitForMultipleObjectsEx;
use crate::types::*;
use crate::user32::message::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, TranslateMessage,
    PM_REMOVE, QS_ALLINPUT, QS_ALLPOSTMESSAGE, QS_PAINT, QS_SENDMESSAGE,
};
use crate::user32::{wm, MSG};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use std::time::Instant;

mod controller513;
mod sta428;
pub use controller513::InternalSetAptCallCtrlOnTlsIfRequired;
pub use sta428::InternalSTAInvoke;

use controller513::AptCallCtrl;

const RPC_E_CALL_CANCELED: HRESULT = 0x8001_0002u32 as i32;
const RPC_E_SERVERCALL_RETRYLATER: HRESULT = 0x8001_010au32 as i32;
const RPC_S_CALLPENDING: HRESULT = 0x8001_0115u32 as i32;
const RPC_S_WAITONTIMER: HRESULT = 0x8001_0116u32 as i32;
const RPC_E_NO_SYNC: HRESULT = 0x8001_0120u32 as i32;
const COWAIT_WAITALL: u32 = 1;
const COWAIT_ALERTABLE: u32 = 2;
const COWAIT_INPUTAVAILABLE: u32 = 4;
const COWAIT_DISPATCH_WINDOW_MESSAGES: u32 = 0x10;
const MAX_MODAL_BLOCK_DEPTH: u32 = 16;
const MAX_SEND_RECEIVE_BLOCK_WAIT_MS: u32 = 250;
const PENDINGMSG_CANCELCALL: i32 = 0;
const PENDINGTYPE_TOPLEVEL: u64 = 1;
const PENDINGTYPE_NESTED: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalLoopKind {
    CoWait,
    SendReceive,
}

/// Per-thread active Classic STA modal loop frame (`CCliModalLoop`) produced
/// by `CoWaitForMultipleHandles` / `CoWaitForMultipleObjects` or
/// `InternalCMLSendReceive`, owned by the generation's [`AptCallCtrl`].
pub(super) struct ModalLoop {
    ctrl: Rc<AptCallCtrl>,
    pub(super) apartment_id: ApartmentId,
    pub(super) logical_tid: Guid,
    kind: ModalLoopKind,
    flags: u32,
    timeout: Cell<u32>,
    start: Instant,
    timer_start: Cell<Instant>,
    wake_mask: u32,
    dispatch_windows: bool,
    nested_loop: bool,
    hr: Cell<HRESULT>,
    quit: Cell<Option<i32>>,
    block_depth: Cell<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalLoopMatch {
    None,
    Nested { elapsed_ms: u32 },
    OtherLogicalThread,
}

fn current_logical_thread_id() -> Guid {
    let mut bytes = [0u8; 16];
    unsafe {
        let _ = CoGetCurrentLogicalThreadId(bytes.as_mut_ptr());
    }
    Guid::from_bytes(bytes)
}

fn active_modal_loop_for_incoming(id: ApartmentId, logical_tid: Guid) -> ModalLoopMatch {
    match controller513::current_for_sta(id) {
        Some(ctrl) => ctrl.match_incoming(id, logical_tid),
        None => ModalLoopMatch::None,
    }
}

pub(super) struct ModalLoopGuard {
    state: Rc<ModalLoop>,
}

impl ModalLoopGuard {
    fn push(state: Rc<ModalLoop>) -> Option<Self> {
        if !state.ctrl.push_frame(Rc::clone(&state)) {
            return None;
        }
        Some(Self { state })
    }
}

impl Drop for ModalLoopGuard {
    fn drop(&mut self) {
        self.state.ctrl.pop_frame(&self.state);
        if let Some(code) = self.state.quit.take() {
            unsafe {
                PostQuitMessage(code);
            }
        }
    }
}

pub(super) struct MsgFilterGuard {
    ctrl: Rc<AptCallCtrl>,
    prev: bool,
}

impl Drop for MsgFilterGuard {
    fn drop(&mut self) {
        self.ctrl.set_in_msg_filter(self.prev);
    }
}

pub(super) struct RetryTimerGuard {
    state: Rc<ModalLoop>,
}

impl Drop for RetryTimerGuard {
    fn drop(&mut self) {
        if matches!(
            self.state.hr.get(),
            RPC_S_WAITONTIMER | RPC_E_SERVERCALL_RETRYLATER
        ) {
            self.state.hr.set(RPC_S_CALLPENDING);
        }
        self.state.timeout.set(MAX_SEND_RECEIVE_BLOCK_WAIT_MS);
        self.state.timer_start.set(Instant::now());
    }
}

pub(super) struct SendReceiveModalGuard {
    guard: ModalLoopGuard,
}

impl SendReceiveModalGuard {
    pub(super) fn record_quit(&self, code: i32) {
        self.guard.state.quit.set(Some(code));
    }

    pub(super) fn take_deferred_quit(&self) -> Option<i32> {
        self.guard.state.quit.take()
    }

    pub(super) unsafe fn peek_controller_ranges(&self, msg: &mut MSG, remove_flags: u32) -> bool {
        if self.guard.state.ctrl.is_retired() {
            return false;
        }
        self.guard.state.ctrl.peek_ranges(msg, remove_flags)
    }

    pub(super) fn enter_msg_filter(&self) -> MsgFilterGuard {
        let prev = self.guard.state.ctrl.is_in_msg_filter();
        self.guard.state.ctrl.set_in_msg_filter(true);
        MsgFilterGuard {
            ctrl: Rc::clone(&self.guard.state.ctrl),
            prev,
        }
    }

    pub(super) fn enter_retry_timer(&self, bounded_ms: u32) -> RetryTimerGuard {
        self.guard.state.timeout.set(bounded_ms);
        self.guard.state.timer_start.set(Instant::now());
        if self.guard.state.hr.get() == RPC_S_CALLPENDING {
            self.guard.state.hr.set(RPC_S_WAITONTIMER);
        }
        RetryTimerGuard {
            state: Rc::clone(&self.guard.state),
        }
    }
}

/// Lazily acquires the Classic STA generation's real [`AptCallCtrl`] and
/// pushes a `SendReceive` `CCliModalLoop` frame for `InternalCMLSendReceive`.
pub(super) fn enter_send_receive_modal_loop(
    apartment_id: ApartmentId,
    wake_mask: u32,
) -> Result<SendReceiveModalGuard, HRESULT> {
    const VALID_WAKE_MASK: u32 = QS_ALLINPUT | QS_ALLPOSTMESSAGE;
    let ctrl = controller513::acquire_for_sta(apartment_id);
    let logical_tid = current_logical_thread_id();
    let nested_loop = !ctrl.is_empty();
    let sanitized_mask = match wake_mask & VALID_WAKE_MASK {
        0 => QS_ALLINPUT,
        m => m,
    };
    let now = Instant::now();
    let state = Rc::new(ModalLoop {
        ctrl,
        apartment_id,
        logical_tid,
        kind: ModalLoopKind::SendReceive,
        flags: 0,
        timeout: Cell::new(MAX_SEND_RECEIVE_BLOCK_WAIT_MS),
        start: now,
        timer_start: Cell::new(now),
        wake_mask: sanitized_mask,
        dispatch_windows: false,
        nested_loop,
        hr: Cell::new(RPC_S_CALLPENDING),
        quit: Cell::new(None),
        block_depth: Cell::new(0),
    });
    let Some(guard) = ModalLoopGuard::push(state) else {
        return Err(E_UNEXPECTED);
    };
    Ok(SendReceiveModalGuard { guard })
}

impl ModalLoop {
    fn is_pending(&self) -> bool {
        matches!(self.hr.get(), RPC_S_WAITONTIMER | RPC_S_CALLPENDING)
    }

    pub(super) fn elapsed_ms(&self) -> u32 {
        self.start.elapsed().as_millis().min(u32::MAX as u128) as u32
    }

    fn timer_elapsed_ms(&self) -> u32 {
        self.timer_start
            .get()
            .elapsed()
            .as_millis()
            .min(u32::MAX as u128) as u32
    }

    fn remaining_ms(&self) -> u32 {
        let timeout = self.timeout.get();
        if timeout == INFINITE {
            INFINITE
        } else {
            timeout.saturating_sub(self.timer_elapsed_ms())
        }
    }

    fn block_wait_ms(&self) -> u32 {
        match self.kind {
            ModalLoopKind::CoWait => self.remaining_ms(),
            ModalLoopKind::SendReceive => {
                if self.hr.get() == RPC_S_WAITONTIMER {
                    self.remaining_ms().min(MAX_SEND_RECEIVE_BLOCK_WAIT_MS)
                } else {
                    MAX_SEND_RECEIVE_BLOCK_WAIT_MS
                }
            }
        }
    }

    unsafe fn handle_wake_for_msg(&self) -> bool {
        let decision = if self.ctrl.is_in_msg_filter() {
            S_OK
        } else {
            struct FilterGuard(Rc<AptCallCtrl>);
            impl Drop for FilterGuard {
                fn drop(&mut self) {
                    self.0.set_in_msg_filter(false);
                }
            }
            self.ctrl.set_in_msg_filter(true);
            let _fg = FilterGuard(Rc::clone(&self.ctrl));
            notify_filter(self.apartment_id, self.elapsed_ms(), self.nested_loop)
        };
        if decision != S_OK {
            self.hr.set(decision);
            return false;
        }
        pump(self)
    }

    /// Executes one `CCliModalLoop::BlockFn(&NULL, 0, NULL)` step on this
    /// active Classic STA modal loop (`combase.dll` RVA `0x211fc`).
    unsafe fn block_once(&self) -> HRESULT {
        if self.ctrl.is_retired() || current_apartment_id() != Some(self.apartment_id) {
            return E_UNEXPECTED;
        }
        let depth = self.block_depth.get();
        if depth >= MAX_MODAL_BLOCK_DEPTH {
            return E_UNEXPECTED;
        }
        struct DepthGuard<'a>(&'a Cell<u32>);
        impl Drop for DepthGuard<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get().saturating_sub(1));
            }
        }
        self.block_depth.set(depth + 1);
        let _dg = DepthGuard(&self.block_depth);

        // Once the modal loop has settled on a terminal HRESULT (timed out,
        // canceled by IMessageFilter, or completed via alertable APC), return
        // it immediately instead of blocking unboundedly.
        if !self.is_pending() {
            return self.hr.get();
        }

        let remaining = self.block_wait_ms();
        let mode = match self.kind {
            ModalLoopKind::CoWait => {
                self.flags & (COWAIT_WAITALL | COWAIT_ALERTABLE | COWAIT_INPUTAVAILABLE)
            }
            // Retail CCliModalLoop::BlockFn (0x212b1..0x212ba): when fCoWait == 0,
            // OR MWMO_INPUTAVAILABLE (0x4) so queued RPC/DDE/sent messages wake immediately.
            ModalLoopKind::SendReceive => COWAIT_INPUTAVAILABLE,
        };
        let null_handle: HANDLE = null_mut();
        let result = MsgWaitForMultipleObjectsEx(0, &null_handle, remaining, self.wake_mask, mode);
        match result {
            WAIT_OBJECT_0 => {
                let _ = self.handle_wake_for_msg();
                self.hr.get()
            }
            WAIT_TIMEOUT => {
                if self.hr.get() == RPC_S_WAITONTIMER && self.timeout.get() != INFINITE {
                    self.hr.set(RPC_E_SERVERCALL_RETRYLATER);
                } else {
                    let _ = self.handle_wake_for_msg();
                }
                self.hr.get()
            }
            WAIT_FAILED => {
                self.hr.set(RPC_E_SERVERCALL_RETRYLATER);
                RPC_E_SERVERCALL_RETRYLATER
            }
            _ => {
                // E.g. WAIT_IO_COMPLETION during a COWAIT_ALERTABLE wait.
                self.hr.set(S_OK);
                S_OK
            }
        }
    }
}

thread_local! {
    // Store the apartment's owned reference as a raw pointer. Guest Release
    // is safe at final CoUninitialize, never in a host TLS destructor.
    static FILTER: Cell<Option<(ApartmentId, *mut c_void)>> = const { Cell::new(None) };
}

/// Borrow the active filter without temporarily changing registration.
/// Recheck after AddRef, which can replace the filter or retire the STA.
pub(super) fn registered_message_filter(id: ApartmentId) -> Option<*mut c_void> {
    let (owner, ptr) = FILTER.try_with(Cell::get).ok()??;
    (owner == id && !ptr.is_null()).then_some(ptr)
}

pub(super) fn current_call_ctrl_mirror() -> Option<usize> {
    controller513::current_call_ctrl_mirror()
}

pub(super) fn cleanup_tls() {
    controller513::cleanup_tls();
}

pub(super) fn uninitialize(id: ApartmentId) {
    sta428::uninitialize(id);
    controller513::uninitialize(id);
    let old = FILTER.with(|slot| {
        if slot.get().is_some_and(|(owner, _)| owner == id) {
            slot.take()
        } else {
            None
        }
    });
    if let Some((_, ptr)) = old {
        unsafe {
            com_call_release(ptr);
        }
    }
}

// A guest AddRef, message handler or APC can release or replace an output
// allocation. Never carry a direct writable reference through the callback.
struct Output<T> {
    ptr: *mut T,
    watch: crate::heap::OutputWatch,
    reservation: Option<memory::GuestReservation>,
}

impl<T: Copy> Output<T> {
    unsafe fn capture(ptr: *mut T) -> Option<Self> {
        let addr = ptr as usize;
        let len = size_of::<T>();
        let watch = crate::heap::OutputWatch::new(addr, len)?;
        if inaccessible(addr, len, true).is_some() {
            return None;
        }
        let reservation = crate::heap::private_output_reservation(addr, len).ok()?;
        Some(Self {
            ptr,
            watch,
            reservation,
        })
    }

    unsafe fn store(&self, value: T) -> bool {
        self.watch
            .with_live(|| {
                let addr = self.ptr as usize;
                let len = size_of::<T>();
                if let Some(res) = self.reservation {
                    memory::with_heap_spans(&[(res, addr, len, true)], || {
                        self.ptr.write_unaligned(value);
                    })
                    .is_some()
                } else if inaccessible(addr, len, true).is_none() {
                    self.ptr.write_unaligned(value);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
    }
}

pub unsafe extern "win64" fn CoRegisterMessageFilter(
    filter: *mut c_void,
    previous: *mut *mut c_void,
) -> HRESULT {
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return CO_E_NOT_SUPPORTED;
    };
    let previous = if previous.is_null() {
        None
    } else {
        let Some(out) = Output::capture(previous) else {
            return E_POINTER;
        };
        Some(out)
    };
    if !filter.is_null() {
        // Confirm all slots this implementation uses before taking ownership.
        for slot in [1, 2, 5] {
            if let Err(hr) = method(filter, slot) {
                return hr;
            }
        }
    }
    // A guest AddRef can re-enter COM, including uninitializing the STA.
    let retained = ComPtr::retain(filter);
    if current_apartment_id() != Some(id) {
        return CO_E_NOT_SUPPORTED;
    }
    let old = FILTER.with(|slot| slot.get());
    if let Some(out) = &previous {
        if !out.store(old.map_or(null_mut(), |(_, ptr)| ptr)) {
            return E_POINTER;
        }
    }
    let new = retained.map(|filter| (id, filter.into_raw()));
    FILTER.with(|slot| slot.set(new));
    if let (None, Some((_, ptr))) = (previous, old) {
        com_call_release(ptr);
    }
    S_OK
}

unsafe fn notify_filter(id: ApartmentId, elapsed_ms: u32, nested: bool) -> HRESULT {
    let filter = FILTER.with(|slot| slot.get());
    let Some((_, ptr)) = filter.filter(|(owner, _)| *owner == id) else {
        return S_OK;
    };
    // MessagePending can revoke or replace its own registration. Hold a
    // separate reference and no TLS borrow across that call.
    let Some(held) = ComPtr::retain(ptr) else {
        return E_POINTER;
    };
    if current_apartment_id() != Some(id) || FILTER.with(|slot| slot.get()) != Some((id, ptr)) {
        return S_OK;
    }
    let target = match method(held.as_ptr(), 5) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    let pending = if nested {
        PENDINGTYPE_NESTED
    } else {
        PENDINGTYPE_TOPLEVEL
    };
    let action = crate::call_guest8(
        target,
        held.as_ptr() as u64,
        0,
        elapsed_ms as u64,
        pending,
        0,
        0,
        0,
        0,
    ) as i32;
    if action == PENDINGMSG_CANCELCALL {
        RPC_E_CALL_CANCELED
    } else {
        S_OK
    }
}

// PeekMessage dispatches sent messages before scanning. In a default STA wait,
// only the controller's owned RPC/DDE ranges and paint are removed here.
// Ordinary posted messages and hardware input remain in the caller's queue.
// Bound each batch so a busy window cannot starve a signaled wait object, and
// preserve WM_QUIT until the outer wait returns.
unsafe fn pump(loop_state: &ModalLoop) -> bool {
    const PM_NOYIELD: u32 = 2;
    const REMOVE: u32 = PM_REMOVE | PM_NOYIELD;
    const PAINT: u32 = REMOVE | ((QS_PAINT | QS_SENDMESSAGE) << 16);
    let mut last_paint = None;
    for _ in 0..100 {
        if !loop_state.is_pending()
            || loop_state.ctrl.is_retired()
            || current_apartment_id() != Some(loop_state.apartment_id)
        {
            return false;
        }
        let mut msg = MSG::default();
        let got_msg = if loop_state.ctrl.peek_ranges(&mut msg, REMOVE) {
            true
        } else if loop_state.dispatch_windows {
            PeekMessageW(&mut msg, null_mut(), 0, 0, REMOVE) != FALSE
        } else {
            PeekMessageW(&mut msg, null_mut(), 0, 0, PAINT) != FALSE
        };
        if !got_msg {
            return false;
        }
        if msg.message == wm::QUIT {
            loop_state.quit.set(Some(msg.wparam as i32));
            continue;
        }
        // Invalidated windows keep generating WM_PAINT until validated.
        if msg.message == wm::PAINT {
            if last_paint == Some(msg.hwnd) {
                return false;
            }
            last_paint = Some(msg.hwnd);
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    true
}

unsafe fn finish_wait(result: u32, index: &Output<u32>) -> HRESULT {
    match result {
        WAIT_TIMEOUT => RPC_S_CALLPENDING,
        WAIT_FAILED => {
            let code = crate::teb::last_error();
            if code == 0 {
                E_FAIL
            } else {
                (0x8007_0000 | (code & 0xffff)) as i32
            }
        }
        _ => {
            // Includes WAIT_ABANDONED_0 + i and WAIT_IO_COMPLETION.
            if index.store(result) {
                S_OK
            } else {
                E_POINTER
            }
        }
    }
}

// CWMO_DISPATCH_CALLS and CWMO_DISPATCH_WINDOW_MESSAGES correspond to
// bits 3 and 4 in COWAIT_FLAGS. The first has an effect only in an ASTA.
pub unsafe extern "win64" fn CoWaitForMultipleObjects(
    flags: u32,
    timeout: u32,
    count: u32,
    handles: *const HANDLE,
    index: *mut u32,
) -> HRESULT {
    if flags & !3 != 0 || count > 56 {
        return E_INVALIDARG;
    }
    CoWaitForMultipleHandles(flags << 3, timeout, count, handles, index)
}

pub unsafe extern "win64" fn CoWaitForMultipleHandles(
    flags: u32,
    timeout: u32,
    count: u32,
    handles: *const HANDLE,
    index: *mut u32,
) -> HRESULT {
    if index.is_null() {
        return E_INVALIDARG;
    }
    let Some(index) = Output::capture(index) else {
        return E_POINTER;
    };
    if !index.store(0) {
        return E_POINTER;
    }
    if handles.is_null() {
        return E_INVALIDARG;
    }
    if count == 0 {
        return RPC_E_NO_SYNC;
    }
    if count > 64 {
        return E_INVALIDARG;
    }
    let mut snapshot: [HANDLE; 64] = [null_mut(); 64];
    let len = count as usize * size_of::<HANDLE>();
    if inaccessible(handles as usize, len, false).is_some() {
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(
        handles.cast::<u8>(),
        snapshot.as_mut_ptr().cast::<u8>(),
        len,
    );
    let handles = snapshot.as_ptr();
    let all = (flags & COWAIT_WAITALL != 0) as BOOL;
    let alertable = (flags & COWAIT_ALERTABLE != 0) as BOOL;
    let wait = |ms| WaitForMultipleObjectsEx(count, handles, all, ms, alertable);
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return finish_wait(wait(timeout), &index);
    };
    let ctrl = controller513::acquire_for_sta(id);
    let start = Instant::now();
    let dispatch_windows = flags & COWAIT_DISPATCH_WINDOW_MESSAGES != 0;
    let wake_mask = if dispatch_windows {
        QS_ALLINPUT | QS_ALLPOSTMESSAGE
    } else {
        QS_SENDMESSAGE | QS_ALLPOSTMESSAGE | QS_PAINT
    };
    let logical_tid = current_logical_thread_id();
    let nested_loop = !ctrl.is_empty();
    let loop_state = Rc::new(ModalLoop {
        ctrl,
        apartment_id: id,
        logical_tid,
        kind: ModalLoopKind::CoWait,
        flags,
        timeout: Cell::new(timeout),
        start,
        timer_start: Cell::new(start),
        wake_mask,
        dispatch_windows,
        nested_loop,
        hr: Cell::new(RPC_S_WAITONTIMER),
        quit: Cell::new(None),
        block_depth: Cell::new(0),
    });
    let Some(_guard) = ModalLoopGuard::push(Rc::clone(&loop_state)) else {
        return E_UNEXPECTED;
    };
    // PeekMessage(PM_NOREMOVE) clears the USER queue's wake bits. Wine's
    // compobj tests still require a normal STA wait to dispatch previously
    // peeked DDE. Include the existing queue in the initial wait-any poll.
    // For wait-all, old input counts only when explicitly requested.
    let mut check_input = all == FALSE || flags & COWAIT_INPUTAVAILABLE != 0;
    // USER can report queued input without checking the explicit handles.
    // Give ready wait-any handles and alertable APCs priority over dispatch.
    if all == FALSE || alertable != FALSE {
        let result = wait(0);
        if result != WAIT_TIMEOUT {
            return finish_wait(result, &index);
        }
    }

    loop {
        match loop_state.hr.get() {
            RPC_S_WAITONTIMER | RPC_S_CALLPENDING => {}
            // Retail ClassicSTAThreadWaitForHandles maps internal timer expiry
            // RPC_E_SERVERCALL_RETRYLATER (0x8001010a) back to RPC_S_CALLPENDING.
            RPC_E_SERVERCALL_RETRYLATER => break RPC_S_CALLPENDING,
            terminal => break terminal,
        }
        let elapsed = loop_state.elapsed_ms();
        let remaining = loop_state.remaining_ms();
        if loop_state.ctrl.is_retired() || current_apartment_id() != Some(id) {
            break finish_wait(wait(remaining), &index);
        }
        if timeout != INFINITE && elapsed > timeout {
            break RPC_S_CALLPENDING;
        }
        // COWAIT's low three flag bits correspond to MWMO flags. Scan old
        // input once, then wait for a new arrival unless a full batch was
        // consumed. A queued WM_USER must not cause a busy loop.
        let mut mode = flags & (COWAIT_WAITALL | COWAIT_ALERTABLE);
        if check_input {
            mode |= COWAIT_INPUTAVAILABLE;
        }
        let result = MsgWaitForMultipleObjectsEx(count, handles, remaining, wake_mask, mode);
        if result != WAIT_OBJECT_0.wrapping_add(count) || result == WAIT_FAILED {
            break finish_wait(result, &index);
        }
        check_input = loop_state.handle_wake_for_msg();
    }
}

/// `HRESULT WINAPI InternalOleModalLoopBlockFn(void)`
///
/// Invokes one `CCliModalLoop::BlockFn(&NULL, 0, NULL)` step on the current
/// thread's active Classic STA modal loop (`CoWaitForMultipleHandles`,
/// `CoWaitForMultipleObjects`, or `InternalCMLSendReceive`). Rejects
/// out-of-loop, wrong-apartment, or excessively nested calls with
/// `E_UNEXPECTED` as an explicit defensive safety guard (retail Windows
/// dereferences `pTls->pCallCtrl->pTopCML` without null checks).
pub unsafe extern "win64" fn InternalOleModalLoopBlockFn() -> HRESULT {
    let Some(active) = controller513::top_modal_loop() else {
        return E_UNEXPECTED;
    };
    active.block_once()
}

#[cfg(test)]
mod tests {
    use super::controller513::{WM_DDE_FIRST, WM_DDE_LAST};

    impl ModalLoopGuard {
        pub(super) fn push_for_test(apartment_id: ApartmentId, logical_tid: Guid) -> Self {
            let ctrl = controller513::acquire_for_sta(apartment_id);
            let now = Instant::now();
            let state = Rc::new(ModalLoop {
                ctrl,
                apartment_id,
                logical_tid,
                kind: ModalLoopKind::CoWait,
                flags: 0,
                timeout: Cell::new(1000),
                start: now,
                timer_start: Cell::new(now),
                wake_mask: 0,
                dispatch_windows: false,
                nested_loop: false,
                hr: Cell::new(RPC_S_WAITONTIMER),
                quit: Cell::new(None),
                block_depth: Cell::new(0),
            });
            Self::push(state).expect("test modal loop stack limit exceeded")
        }
    }

    use super::super::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_once, ComObj};
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, GetCurrentThread, QueueUserAPC, SetEvent,
    };
    use crate::user32::message::{current_queue, PM_NOREMOVE};
    use std::ptr::null;
    use std::sync::OnceLock;

    type Wait = unsafe extern "win64" fn(u32, u32, u32, *const HANDLE, *mut u32) -> HRESULT;
    type Register = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT;

    fn bindings(dll: &str) -> (Wait, Register) {
        let wait = crate::lookup(dll, "CoWaitForMultipleHandles").unwrap();
        let register = crate::lookup(dll, "CoRegisterMessageFilter").unwrap();
        assert_eq!(wait, CoWaitForMultipleHandles as Wait as *const ());
        assert_eq!(register, CoRegisterMessageFilter as Register as *const ());
        unsafe {
            (
                std::mem::transmute::<*const (), Wait>(wait),
                std::mem::transmute::<*const (), Register>(register),
            )
        }
    }

    fn post(message: u32) {
        current_queue().post(MSG {
            message,
            ..MSG::default()
        });
    }

    unsafe fn take(message: u32) -> Option<MSG> {
        let mut msg = MSG::default();
        (PeekMessageW(&mut msg, null_mut(), message, message, PM_REMOVE) != FALSE).then_some(msg)
    }

    #[test]
    fn uninitialized_and_mta_wait_for_kernel_objects_without_pumping() {
        std::thread::spawn(|| unsafe {
            let (wait, register) = bindings("combase.dll");
            let first = CreateEventW(null_mut(), TRUE, FALSE, null());
            let second = CreateEventW(null_mut(), TRUE, TRUE, null());
            assert!(!first.is_null() && !second.is_null());
            let mut raw = [0xa5u8; 22];
            let handles = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            handles.write_unaligned(first);
            handles.add(1).write_unaligned(second);
            let out = raw.as_mut_ptr().add(17).cast::<u32>();
            let mut old = first;
            assert_eq!(register(null_mut(), &mut old), CO_E_NOT_SUPPORTED);
            assert_eq!(old, first);
            assert_eq!(wait(0, 0, 1, handles, null_mut()), E_INVALIDARG);
            assert_eq!(wait(0, 0, 0, null(), out), E_INVALIDARG);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(wait(0, 0, 0, handles, out), RPC_E_NO_SYNC);
            assert_eq!(wait(0, 0, 2, handles, out), S_OK);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(wait(COWAIT_WAITALL, 0, 2, handles, out), RPC_S_CALLPENDING);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(SetEvent(first), TRUE);
            assert_eq!(wait(COWAIT_WAITALL, 0, 2, handles, out), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            let invalid = null_mut();
            assert_eq!(wait(0, 0, 1, &invalid, out), 0x8007_0006u32 as i32);
            assert_eq!((raw[0], raw[21]), (0xa5, 0xa5));
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(register(null_mut(), &mut old), CO_E_NOT_SUPPORTED);
            assert_eq!(old, first);
            post(WM_DDE_FIRST);
            let idle = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert_eq!(wait(0, 1, 1, &idle, out), RPC_S_CALLPENDING);
            assert!(take(WM_DDE_FIRST).is_some());
            CoUninitialize();
            CloseHandle(idle);
            CloseHandle(first);
            CloseHandle(second);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn sta_handles_take_priority_then_sent_dde_and_quit_are_processed() {
        std::thread::spawn(|| unsafe {
            let (wait, _) = bindings("ole32.dll");
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, TRUE, null());
            assert!(!event.is_null());
            let mut index = u32::MAX;
            post(WM_DDE_FIRST);
            assert_eq!(wait(0, 100, 1, &event, &mut index), S_OK);
            assert_eq!(index, 0);
            assert!(take(WM_DDE_FIRST).is_some());

            post(wm::USER);
            post(WM_DDE_LAST);
            PostQuitMessage(42);
            let signal = event as usize;
            current_queue().call(move || {
                SetEvent(signal as HANDLE);
            });
            assert_eq!(wait(0, 200, 1, &event, &mut index), S_OK);
            let quit = take(wm::QUIT).unwrap();
            assert_eq!((quit.message, quit.wparam), (wm::QUIT, 42));
            assert!(take(WM_DDE_LAST).is_none());
            assert_eq!(take(wm::USER).unwrap().message, wm::USER);

            for flags in [0, COWAIT_INPUTAVAILABLE] {
                post(WM_DDE_FIRST);
                let mut m = MSG::default();
                assert_eq!(PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE), TRUE);
                assert_eq!(wait(flags, 3, 1, &event, &mut index), RPC_S_CALLPENDING);
                assert!(take(WM_DDE_FIRST).is_none());
            }
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    unsafe extern "win64" fn apc(data: usize) {
        (data as *mut u32).write_unaligned(123);
    }

    #[test]
    fn object_wait_checks_count_and_opt_in_sta_pump() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut index = u32::MAX;
            assert_eq!(
                CoWaitForMultipleObjects(4, 0, 1, &event, &mut index),
                E_INVALIDARG
            );
            assert_eq!(
                CoWaitForMultipleObjects(0, 0, 57, &event, &mut index),
                E_INVALIDARG
            );
            assert_eq!(index, u32::MAX);
            post(wm::USER);
            assert_eq!(
                CoWaitForMultipleObjects(1, 3, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            assert!(take(wm::USER).is_some());
            post(wm::USER);
            assert_eq!(
                CoWaitForMultipleObjects(2, 3, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            assert!(take(wm::USER).is_none());
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn sta_alertable_wait_reports_completion_before_messages() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut value = 0u32;
            let mut index = 0;
            let target = apc as *const () as usize;
            crate::register_native_va(target as u64, target);
            post(WM_DDE_FIRST);
            assert_ne!(
                QueueUserAPC(
                    Some(apc),
                    GetCurrentThread(),
                    (&mut value as *mut u32) as usize
                ),
                0
            );
            assert_eq!(
                CoWaitForMultipleHandles(COWAIT_ALERTABLE, 100, 1, &event, &mut index),
                S_OK
            );
            assert_eq!((index, value), (WAIT_IO_COMPLETION, 123));
            assert!(take(WM_DDE_FIRST).is_some());
            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[derive(Default)]
    struct Filter {
        calls: Cell<u32>,
        context: Cell<u32>,
        revoke_result: Cell<HRESULT>,
    }

    unsafe extern "win64" fn pending(
        this: *mut ComObj<Filter>,
        _task: usize,
        _elapsed: u32,
        context: u32,
    ) -> u32 {
        let filter = ComObj::inner(this);
        filter.calls.set(filter.calls.get() + 1);
        filter.context.set(context);
        filter
            .revoke_result
            .set(CoRegisterMessageFilter(null_mut(), null_mut()));
        PENDINGMSG_CANCELCALL as u32
    }

    #[test]
    fn sta_filter_owns_transfers_and_releases_reentrant_registrations() {
        std::thread::spawn(|| unsafe {
            let (wait, register) = bindings("combase.dll");
            static SLOT: OnceLock<[usize; 6]> = OnceLock::new();
            let table = register_vtable_once(&SLOT, || {
                [
                    0,
                    com_add_ref::<Filter> as *const () as usize,
                    com_release::<Filter> as *const () as usize,
                    0,
                    0,
                    pending as *const () as usize,
                ]
            });
            let obj = ComObj::new(table, Filter::default());
            let p = obj.cast::<c_void>();
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut bytes = [0xa5u8; 10];
            let old = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(register(p, old), S_OK);
            assert!(old.read_unaligned().is_null());
            assert_eq!(ComObj::ref_count(obj), 2);
            assert_eq!(register(null_mut(), old), S_OK);
            assert_eq!(old.read_unaligned(), p);
            assert_eq!(com_call_release(old.read_unaligned()), 1);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));

            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut index = u32::MAX;
            assert_eq!(register(p, null_mut()), S_OK);
            post(WM_DDE_FIRST);
            assert_eq!(wait(0, 100, 1, &event, &mut index), RPC_E_CALL_CANCELED);
            assert_eq!(index, 0);
            assert!(take(WM_DDE_FIRST).is_some());
            assert_eq!(ComObj::inner(obj).calls.get(), 1);
            assert_eq!(
                ComObj::inner(obj).context.get(),
                PENDINGTYPE_TOPLEVEL as u32
            );
            assert_eq!(ComObj::inner(obj).revoke_result.get(), S_OK);
            assert_eq!(ComObj::ref_count(obj), 1);
            assert_eq!(register(p, null_mut()), S_OK);
            assert_eq!(
                CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                S_FALSE
            );
            CoUninitialize();
            assert_eq!(ComObj::ref_count(obj), 2);
            CoUninitialize();
            assert_eq!(ComObj::ref_count(obj), 1);
            assert_eq!(com_release(obj), 0);
            CloseHandle(event);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn modal_loop_block_fn_rejects_out_of_loop_and_runs_inside_sta_wait() {
        use crate::user32::message::GetQueueStatus;
        use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
        use std::sync::Arc;

        std::thread::spawn(|| unsafe {
            // Uninitialized thread: defensive invalid-state rejection, no null deref.
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);

            // MTA thread: DefaultWaitForHandles has no CCliModalLoop.
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);
            CoUninitialize();

            // Classic STA outside CoWaitForMultipleHandles: rejected cleanly.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);

            // Positive modal wait: worker thread wakes InternalOleModalLoopBlockFn,
            // dispatches callback + WM_QUIT, and outer wait finishes S_OK.
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!event.is_null());
            let q = current_queue();
            let block_hr = Arc::new(AtomicI32::new(0));
            let inner_ran = Arc::new(AtomicU32::new(0));
            let inner_seen_after_block = Arc::new(AtomicU32::new(0));
            let quit_captured = Arc::new(AtomicU32::new(0));
            let block_hr_cb = Arc::clone(&block_hr);
            let inner_ran_cb = Arc::clone(&inner_ran);
            let inner_seen_cb = Arc::clone(&inner_seen_after_block);
            let quit_captured_cb = Arc::clone(&quit_captured);
            let q_cb = Arc::clone(&q);
            let ev_addr = event as usize;
            q.call(move || {
                // Queue::call runs before PeekMessage clears the wake bits.
                // Consume the initiating wake before waiting for a new one.
                GetQueueStatus(QS_SENDMESSAGE);
                let q_worker = Arc::clone(&q_cb);
                let inner_ran_worker = Arc::clone(&inner_ran_cb);
                let worker = std::thread::spawn(move || {
                    q_worker.call(move || {
                        inner_ran_worker.fetch_add(1, Ordering::SeqCst);
                        PostQuitMessage(77);
                        SetEvent(ev_addr as HANDLE);
                    });
                });
                block_hr_cb.store(InternalOleModalLoopBlockFn(), Ordering::SeqCst);
                inner_seen_cb.store(inner_ran_cb.load(Ordering::SeqCst), Ordering::SeqCst);
                quit_captured_cb.store(u32::from(take(wm::QUIT).is_none()), Ordering::SeqCst);
                worker.join().unwrap();
            });
            let mut index = u32::MAX;
            assert_eq!(
                CoWaitForMultipleHandles(
                    COWAIT_DISPATCH_WINDOW_MESSAGES,
                    2000,
                    1,
                    &event,
                    &mut index
                ),
                S_OK
            );
            assert_eq!(index, 0);
            assert_eq!(block_hr.load(Ordering::SeqCst), RPC_S_WAITONTIMER);
            assert_eq!(inner_ran.load(Ordering::SeqCst), 1);
            assert_eq!(inner_seen_after_block.load(Ordering::SeqCst), 1);
            assert_eq!(quit_captured.load(Ordering::SeqCst), 1);
            let quit = take(wm::QUIT).unwrap();
            assert_eq!(quit.wparam, 77);
            // Loop popped cleanly on exit.
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);

            // Timeout inside InternalOleModalLoopBlockFn sets RPC_E_SERVERCALL_RETRYLATER,
            // repeated call returns without hanging, and outer wait maps it to RPC_S_CALLPENDING.
            let first_to = Arc::new(AtomicI32::new(0));
            let second_to = Arc::new(AtomicI32::new(0));
            let first_to_cb = Arc::clone(&first_to);
            let second_to_cb = Arc::clone(&second_to);
            q.call(move || {
                GetQueueStatus(QS_SENDMESSAGE);
                first_to_cb.store(InternalOleModalLoopBlockFn(), Ordering::SeqCst);
                second_to_cb.store(InternalOleModalLoopBlockFn(), Ordering::SeqCst);
            });
            assert_eq!(
                CoWaitForMultipleHandles(0, 25, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            assert_eq!(first_to.load(Ordering::SeqCst), RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                second_to.load(Ordering::SeqCst),
                RPC_E_SERVERCALL_RETRYLATER
            );

            // Recursion depth safety bound prevents stack overflow / recursive hangs.
            let q_rec = Arc::clone(&q);
            let hit_limit = Arc::new(AtomicI32::new(0));
            let depth_seen = Arc::new(AtomicU32::new(0));
            fn recurse(
                q: Arc<crate::user32::message::Queue>,
                depth: Arc<AtomicU32>,
                limit_hr: Arc<AtomicI32>,
                ev: usize,
            ) {
                if limit_hr.load(Ordering::SeqCst) != 0 {
                    return;
                }
                depth.fetch_add(1, Ordering::SeqCst);
                let q2 = Arc::clone(&q);
                let d2 = Arc::clone(&depth);
                let l2 = Arc::clone(&limit_hr);
                q.call(move || recurse(q2, d2, l2, ev));
                let hr = unsafe { InternalOleModalLoopBlockFn() };
                if hr == E_UNEXPECTED {
                    limit_hr.store(hr, Ordering::SeqCst);
                    unsafe {
                        SetEvent(ev as HANDLE);
                    }
                }
            }
            let q_rec2 = Arc::clone(&q_rec);
            let d_rec = Arc::clone(&depth_seen);
            let l_rec = Arc::clone(&hit_limit);
            q_rec.call(move || recurse(q_rec2, d_rec, l_rec, ev_addr));
            assert_eq!(
                CoWaitForMultipleHandles(0, 500, 1, &event, &mut index),
                S_OK
            );
            assert_eq!(hit_limit.load(Ordering::SeqCst), E_UNEXPECTED);
            assert_eq!(depth_seen.load(Ordering::SeqCst), MAX_MODAL_BLOCK_DEPTH + 1);

            // Retiring the caller's index during dispatch must stop copyout,
            // even if the address is still mapped by the process heap.
            use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree};
            let owned = HeapAlloc(GetProcessHeap(), 0, 16) as usize;
            assert_ne!(owned, 0);
            q.call(move || {
                assert_ne!(HeapFree(GetProcessHeap(), 0, owned as *mut c_void), 0);
                SetEvent(ev_addr as HANDLE);
            });
            assert_eq!(
                CoWaitForMultipleHandles(0, 500, 1, &event, (owned + 1) as *mut u32),
                E_POINTER
            );

            CloseHandle(event);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
