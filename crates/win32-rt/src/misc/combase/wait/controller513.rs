//! Per-classic-STA apartment call controller (`CAptCallCtrl`) and
//! `combase!InternalSetAptCallCtrlOnTlsIfRequired`.
//!
//! # Retail PE + PDB evidence
//! Verified statically via `llvm-objdump -d --x86-asm-syntax=intel` and MSF
//! `S_PUB32` public symbols against retail x64 `combase.dll` + matching
//! `combase.pdb`:
//! - Win11 `10.0.22621.317` (ord `519`, RVA `0x1d6de0`):
//!   `HRESULT WINAPI InternalSetAptCallCtrlOnTlsIfRequired(void)` reads
//!   `TEB->ReservedForOle` (`gs:[0x30]+0x1758`) -> `pCallCtrl` (`+0xb0`).
//!   If non-null, returns `S_OK`. Otherwise allocates `0x30` bytes from the
//!   process heap (`g_hHeap`), invokes `CAptCallCtrl::CAptCallCtrl` (`0x6299c`),
//!   and returns `S_OK` or `E_OUTOFMEMORY` (`0x8007000e`).
//! - `CAptCallCtrl::CAptCallCtrl` (`0x6299c`) initializes the `0x30`-byte
//!   object and installs it at `TEB->ReservedForOle + 0xb0`:
//!   - `+0x00`: `_fInMsgFilter` (`BOOL` = `0`, 4-byte padding at `+0x04`)
//!   - `+0x08`: `_pTopCML` (`CCliModalLoop*` = `NULL`)
//!   - `+0x10`: `_WD[0]` (`SWindowData { hWnd = (HWND)-1, wFirstMsg = 0, wLastMsg = 0 }`)
//!   - `+0x20`: `_WD[1]` (`SWindowData { hWnd = NULL, wFirstMsg = 0x3e0 (WM_DDE_FIRST), wLastMsg = 0x3e8 (WM_DDE_LAST) }`)
//! - `CCliModalLoop::PeekRPCAndDDEMessage` (`0x21be4`) iterates `_WD[0..2]`,
//!   skipping entries whose `hWnd == (HWND)-1` and peeking `(hWnd, wFirstMsg, wLastMsg)`.
//! - `CAptCallCtrl::GetMsgFilter` (`0x21f84`) sets `_fInMsgFilter = 1` at `+0x00`
//!   while invoking `IMessageFilter`.
//! - `CCliModalLoop::CCliModalLoop` (`0x20f84`) links onto `pCallCtrl->_pTopCML`,
//!   `CCliModalLoop::BlockFn` (`0x211fc`) drives bounded/timed waits and wake
//!   dispatch (setting `MWMO_INPUTAVAILABLE` when `fCoWait == 0` at `0x212b1`),
//!   and `~CCliModalLoop` (`0x20e50`) pops and re-posts deferred `WM_QUIT`.
//! - Cross-version corroboration: Win10 `10.0.10240.16384` ord `419` RVA
//!   `0x164d90` (`0x38`-byte `CAptCallCtrl`) and Win11 `10.0.26100.863` ord
//!   `520` RVA `0x1aa1d0` (`0x30`-byte `CAptCallCtrl`).
//!
//! # Ownership and anti-tampering invariants
//! - Each Classic STA generation owns a private Rust [`AptCallCtrl`] holding
//!   its authoritative active modal loop stack and message pumping ranges.
//! - The guest-visible `0x30`-byte Win11 mirror lives in a [`ProcessView`]
//!   published at owned `InternalTlsAllocData` `TEB->ReservedForOle + 0xb0`.
//! - No host Rust pointer is ever written into the mirror (`+0x08` remains `0`),
//!   and runtime code never reads back or dereferences guest-edited mirror
//!   fields or `+0xb0` links.
//! - Retail `InternalSetAptCallCtrlOnTlsIfRequired` dereferences
//!   `TEB->ReservedForOle` without apartment checks; this implementation
//!   defensively rejects uninitialized/closing threads with `E_UNEXPECTED` and
//!   MTA threads with `CO_E_NOT_SUPPORTED`.

use super::super::ole_tls::{self, CallCtrlSlot};
use super::super::{current_apartment_id, ApartmentId, CO_E_NOT_SUPPORTED, E_UNEXPECTED};
use super::{ModalLoop, ModalLoopMatch};
use crate::com::Guid;
use crate::heap::ProcessView;
use crate::misc::ole32;
use crate::misc::oleaut32::marshal::check;
use crate::types::{E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, HWND, S_OK};
use crate::user32::message::PeekMessageW;
use crate::user32::MSG;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::rc::Rc;

pub(super) const APT_CALL_CTRL_SIZE: usize = 0x30;
pub(super) const INVALID_HWND: usize = usize::MAX;
pub(super) const WM_DDE_FIRST: u32 = 0x03e0;
pub(super) const WM_DDE_LAST: u32 = 0x03e8;
const OLETLS_APARTMENTTHREADED: u32 = 0x80;
const MAX_MODAL_FRAMES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MessageRange {
    pub hwnd: usize,
    pub first_msg: u32,
    pub last_msg: u32,
}

impl MessageRange {
    const fn default_ranges() -> [Self; 2] {
        [
            Self {
                hwnd: INVALID_HWND,
                first_msg: 0,
                last_msg: 0,
            },
            Self {
                hwnd: 0,
                first_msg: WM_DDE_FIRST,
                last_msg: WM_DDE_LAST,
            },
        ]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
struct WindowDataMirror {
    hwnd: usize,
    first_msg: u32,
    last_msg: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
struct AptCallCtrlMirror {
    in_msg_filter: u32,
    _pad: u32,
    top_cml: usize,
    windows: [WindowDataMirror; 2],
}

const _: () = {
    assert!(size_of::<WindowDataMirror>() == 0x10);
    assert!(size_of::<AptCallCtrlMirror>() == APT_CALL_CTRL_SIZE);
    assert!(offset_of!(AptCallCtrlMirror, in_msg_filter) == 0x00);
    assert!(offset_of!(AptCallCtrlMirror, top_cml) == 0x08);
    assert!(offset_of!(AptCallCtrlMirror, windows) == 0x10);
};

/// Private per-classic-STA generation apartment call controller owning the
/// active `CCliModalLoop` stack, authoritative message pumping ranges, and an
/// optional guest-visible Win11 `0x30`-byte `CAptCallCtrl` `ProcessView` mirror.
pub(super) struct AptCallCtrl {
    apartment_id: ApartmentId,
    in_msg_filter: Cell<bool>,
    ranges: Cell<[MessageRange; 2]>,
    frames: RefCell<Vec<Rc<ModalLoop>>>,
    mirror: RefCell<Option<ProcessView>>,
    retired: Cell<bool>,
}

thread_local! {
    static CALL_CTRL: RefCell<Option<Rc<AptCallCtrl>>> = const { RefCell::new(None) };
}

impl AptCallCtrl {
    fn new(apartment_id: ApartmentId) -> Self {
        Self {
            apartment_id,
            in_msg_filter: Cell::new(false),
            ranges: Cell::new(MessageRange::default_ranges()),
            frames: RefCell::new(Vec::new()),
            mirror: RefCell::new(None),
            retired: Cell::new(false),
        }
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.get()
    }

    pub(super) fn mirror_addr(&self) -> Option<usize> {
        self.mirror
            .try_borrow()
            .ok()?
            .as_ref()
            .map(|view| view.as_ptr() as usize)
    }

    fn snapshot_mirror(&self) -> AptCallCtrlMirror {
        let r = self.ranges.get();
        AptCallCtrlMirror {
            in_msg_filter: u32::from(self.in_msg_filter.get()),
            _pad: 0,
            // Never expose host Rust addresses into guest-visible memory.
            top_cml: 0,
            windows: [
                WindowDataMirror {
                    hwnd: r[0].hwnd,
                    first_msg: r[0].first_msg,
                    last_msg: r[0].last_msg,
                },
                WindowDataMirror {
                    hwnd: r[1].hwnd,
                    first_msg: r[1].first_msg,
                    last_msg: r[1].last_msg,
                },
            ],
        }
    }

    unsafe fn write_mirror_bytes(ptr: *mut c_void, value: AptCallCtrlMirror) -> bool {
        if ptr.is_null() {
            return false;
        }
        if crate::heap::size(ptr) != Some(APT_CALL_CTRL_SIZE)
            || check(ptr.cast(), APT_CALL_CTRL_SIZE, true).is_err()
        {
            return false;
        }
        ptr.cast::<AptCallCtrlMirror>().write_unaligned(value);
        true
    }

    pub(super) fn sync_mirror(&self) -> bool {
        if self.retired.get() {
            return false;
        }
        let Some(addr) = self.mirror_addr() else {
            return false;
        };
        unsafe { Self::write_mirror_bytes(addr as *mut c_void, self.snapshot_mirror()) }
    }

    fn ensure_mirror(&self) -> Result<usize, HRESULT> {
        if self.retired.get() {
            return Err(E_UNEXPECTED);
        }
        if let Some(addr) = self.mirror_addr() {
            if unsafe { Self::write_mirror_bytes(addr as *mut c_void, self.snapshot_mirror()) } {
                return Ok(addr);
            }
            return Err(E_POINTER);
        }
        let Some(view) = ProcessView::new(APT_CALL_CTRL_SIZE) else {
            return Err(E_OUTOFMEMORY);
        };
        let ptr = view.as_ptr();
        if !unsafe { Self::write_mirror_bytes(ptr, self.snapshot_mirror()) } {
            return Err(E_POINTER);
        }
        let addr = ptr as usize;
        self.mirror.replace(Some(view));
        Ok(addr)
    }

    pub(super) fn is_in_msg_filter(&self) -> bool {
        self.in_msg_filter.get()
    }

    pub(super) fn set_in_msg_filter(&self, active: bool) {
        self.in_msg_filter.set(active);
        let _ = self.sync_mirror();
    }

    /// Mirrors `CCliModalLoop::PeekRPCAndDDEMessage` (`0x21be4`): iterates this
    /// controller's owned `_WD[0..2]` message ranges, skipping `INVALID_HWND`.
    pub(super) unsafe fn peek_ranges(&self, msg: &mut MSG, remove_flags: u32) -> bool {
        for range in self.ranges.get() {
            if range.hwnd == INVALID_HWND {
                continue;
            }
            if PeekMessageW(
                msg,
                range.hwnd as HWND,
                range.first_msg,
                range.last_msg,
                remove_flags,
            ) != FALSE
            {
                return true;
            }
        }
        false
    }

    pub(super) fn is_empty(&self) -> bool {
        self.frames.borrow().is_empty()
    }

    pub(super) fn push_frame(&self, frame: Rc<ModalLoop>) -> bool {
        let mut frames = self.frames.borrow_mut();
        if frames.len() >= MAX_MODAL_FRAMES {
            return false;
        }
        frames.push(frame);
        true
    }

    pub(super) fn pop_frame(&self, target: &Rc<ModalLoop>) {
        if let Ok(mut frames) = self.frames.try_borrow_mut() {
            if let Some(pos) = frames.iter().rposition(|entry| Rc::ptr_eq(entry, target)) {
                frames.remove(pos);
            }
        }
    }

    pub(super) fn top_frame(&self) -> Option<Rc<ModalLoop>> {
        self.frames.borrow().last().cloned()
    }

    pub(super) fn match_incoming(&self, id: ApartmentId, logical_tid: Guid) -> ModalLoopMatch {
        if self.apartment_id != id || self.retired.get() {
            return ModalLoopMatch::None;
        }
        let frames = self.frames.borrow();
        let mut saw_active = false;
        for frame in frames.iter().rev() {
            if frame.apartment_id != id {
                continue;
            }
            saw_active = true;
            if frame.logical_tid == logical_tid {
                return ModalLoopMatch::Nested {
                    elapsed_ms: frame.elapsed_ms(),
                };
            }
        }
        if saw_active {
            ModalLoopMatch::OtherLogicalThread
        } else {
            ModalLoopMatch::None
        }
    }

    fn retire_and_clear(&self, clear_tls: bool) {
        self.retired.set(true);
        let view = self
            .mirror
            .try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(view) = view {
            let addr = view.as_ptr() as usize;
            if clear_tls {
                ole_tls::clear_call_ctrl(addr);
            }
            drop(view);
        }
    }
}

fn require_classic_sta_for_ctrl() -> Result<ApartmentId, HRESULT> {
    if ole32::thread_state_closing() {
        return Err(E_UNEXPECTED);
    }
    let (com_refs, _ole_refs, model, _state) = ole32::thread_snapshot();
    if com_refs == 0 {
        return Err(E_UNEXPECTED);
    }
    if model != OLETLS_APARTMENTTHREADED {
        return Err(CO_E_NOT_SUPPORTED);
    }
    match current_apartment_id() {
        Some(id @ ApartmentId::Sta(_)) => Ok(id),
        Some(ApartmentId::Mta(_)) => Err(CO_E_NOT_SUPPORTED),
        None => Err(E_UNEXPECTED),
    }
}

/// Lazily acquire the current Classic STA generation's private [`AptCallCtrl`].
/// Used by `CoWaitForMultipleHandles` and `InternalCMLSendReceive` so they share
/// the exact same controller installed by `InternalSetAptCallCtrlOnTlsIfRequired`
/// without introducing new readiness checks or regressions.
pub(super) fn acquire_for_sta(apartment_id: ApartmentId) -> Rc<AptCallCtrl> {
    let (ctrl, stale) = CALL_CTRL.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_ref() {
            if existing.apartment_id == apartment_id && !existing.retired.get() {
                return (Rc::clone(existing), None);
            }
        }
        let fresh = Rc::new(AptCallCtrl::new(apartment_id));
        let old = guard.replace(Rc::clone(&fresh));
        (fresh, old)
    });
    if let Some(old) = stale {
        old.retire_and_clear(true);
    }
    // Best-effort mirror publication when owned TlsData is already installed and
    // its +0xb0 slot is vacant; never fails CoWait / SendReceive on shadow heap
    // or guest-tampered ReservedForOle.
    if matches!(ole_tls::read_call_ctrl(), CallCtrlSlot::Value(0)) {
        if let Ok(addr) = ctrl.ensure_mirror() {
            let _ = ole_tls::set_call_ctrl(addr);
        }
    }
    ctrl
}

pub(super) fn current_for_sta(apartment_id: ApartmentId) -> Option<Rc<AptCallCtrl>> {
    CALL_CTRL
        .try_with(|slot| {
            let guard = slot.borrow();
            let ctrl = guard.as_ref()?;
            (ctrl.apartment_id == apartment_id && !ctrl.retired.get()).then(|| Rc::clone(ctrl))
        })
        .ok()
        .flatten()
}

pub(super) fn top_modal_loop() -> Option<Rc<ModalLoop>> {
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return None;
    };
    current_for_sta(id)?.top_frame()
}

pub(super) fn current_call_ctrl_mirror() -> Option<usize> {
    let Some(id @ ApartmentId::Sta(_)) = current_apartment_id() else {
        return None;
    };
    current_for_sta(id)?.mirror_addr()
}

pub(super) fn uninitialize(apartment_id: ApartmentId) {
    let retired = CALL_CTRL
        .try_with(|slot| {
            let mut guard = slot.borrow_mut();
            if guard
                .as_ref()
                .is_some_and(|ctrl| ctrl.apartment_id == apartment_id)
            {
                guard.take()
            } else {
                None
            }
        })
        .ok()
        .flatten();
    if let Some(ctrl) = retired {
        ctrl.retire_and_clear(true);
    }
}

pub(super) fn cleanup_tls() {
    let retired = CALL_CTRL
        .try_with(|slot| slot.borrow_mut().take())
        .ok()
        .flatten();
    if let Some(ctrl) = retired {
        ctrl.retire_and_clear(false);
    }
}

/// `HRESULT WINAPI InternalSetAptCallCtrlOnTlsIfRequired(void)`
///
/// Installs the current Classic STA generation's private `CAptCallCtrl` and
/// mirrors its Win11 `0x30`-byte layout into a `ProcessView` published at owned
/// `TEB->ReservedForOle + 0xb0`. Repeated calls on the same STA generation
/// preserve the exact same mirror pointer. Defensively rejects uninitialized or
/// closing threads with `E_UNEXPECTED`, MTA threads with `CO_E_NOT_SUPPORTED`,
/// and externally supplied/tampered `ReservedForOle` or `+0xb0` slots with
/// `CO_E_NOT_SUPPORTED`.
pub unsafe extern "win64" fn InternalSetAptCallCtrlOnTlsIfRequired() -> HRESULT {
    let apt_id = match require_classic_sta_for_ctrl() {
        Ok(id) => id,
        Err(hr) => return hr,
    };

    let mut tls_ptr = null_mut();
    let hr = ole_tls::InternalTlsAllocData(&mut tls_ptr);
    if hr != S_OK {
        return hr;
    }
    if tls_ptr.is_null() {
        return E_UNEXPECTED;
    }

    if require_classic_sta_for_ctrl() != Ok(apt_id) {
        return E_UNEXPECTED;
    }

    let (existing_ctrl, stale) = CALL_CTRL.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(cur) = guard.as_ref() {
            if cur.apartment_id == apt_id && !cur.retired.get() {
                return (Some(Rc::clone(cur)), None);
            }
        }
        (None, guard.take())
    });
    if let Some(old) = stale {
        old.retire_and_clear(true);
    }

    let expected_addr = existing_ctrl.as_ref().and_then(|c| c.mirror_addr());

    match ole_tls::read_call_ctrl() {
        CallCtrlSlot::Uninstalled => return E_UNEXPECTED,
        CallCtrlSlot::Inaccessible => return E_POINTER,
        CallCtrlSlot::Value(0) => {}
        CallCtrlSlot::Value(cur) => {
            if expected_addr != Some(cur) {
                log::warn!(
                    "InternalSetAptCallCtrlOnTlsIfRequired refused externally supplied pCallCtrl slot"
                );
                return CO_E_NOT_SUPPORTED;
            }
        }
    }

    let (ctrl, is_new) = match existing_ctrl {
        Some(ctrl) => (ctrl, false),
        None => (Rc::new(AptCallCtrl::new(apt_id)), true),
    };

    let mirror_addr = match ctrl.ensure_mirror() {
        Ok(addr) => addr,
        Err(err) => {
            if is_new {
                ctrl.retire_and_clear(false);
            }
            return err;
        }
    };

    if !ole_tls::set_call_ctrl(mirror_addr) {
        if is_new {
            ctrl.retire_and_clear(false);
        } else if expected_addr.is_none() {
            let _ = ctrl.mirror.try_borrow_mut().map(|mut slot| slot.take());
        }
        return E_POINTER;
    }

    if is_new {
        let displaced = CALL_CTRL.with(|slot| slot.borrow_mut().replace(ctrl));
        if let Some(old) = displaced {
            old.retire_and_clear(false);
        }
    }

    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::super::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use super::super::{
        CoRegisterMessageFilter, CoWaitForMultipleHandles, InternalOleModalLoopBlockFn,
        PENDINGMSG_CANCELCALL, RPC_E_CALL_CANCELED, RPC_S_CALLPENDING,
    };
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_once, ComObj};
    use crate::kernel32::memory::{GetProcessHeap, HeapFree};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
    use crate::types::TRUE;
    use crate::user32::message::{current_queue, PM_REMOVE};
    use crate::user32::wm;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    const COINIT_MULTITHREADED: u32 = 0x0;

    unsafe fn read_tls_call_ctrl() -> usize {
        let teb = crate::teb::current();
        let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
        assert!(!tls.is_null());
        tls.add(ole_tls::CALL_CTRL_OFFSET)
            .cast::<usize>()
            .read_unaligned()
    }

    unsafe fn assert_canonical_mirror(ctrl_addr: usize, expected_in_filter: u32) {
        assert_ne!(ctrl_addr, 0);
        assert_eq!(
            crate::heap::size(ctrl_addr as *mut c_void),
            Some(APT_CALL_CTRL_SIZE)
        );
        let base = ctrl_addr as *const u8;
        assert_eq!(base.add(0x00).cast::<u32>().read_unaligned(), expected_in_filter);
        assert_eq!(base.add(0x04).cast::<u32>().read_unaligned(), 0);
        assert_eq!(base.add(0x08).cast::<usize>().read_unaligned(), 0);
        assert_eq!(base.add(0x10).cast::<usize>().read_unaligned(), INVALID_HWND);
        assert_eq!(base.add(0x18).cast::<u32>().read_unaligned(), 0);
        assert_eq!(base.add(0x1c).cast::<u32>().read_unaligned(), 0);
        assert_eq!(base.add(0x20).cast::<usize>().read_unaligned(), 0);
        assert_eq!(base.add(0x28).cast::<u32>().read_unaligned(), WM_DDE_FIRST);
        assert_eq!(base.add(0x2c).cast::<u32>().read_unaligned(), WM_DDE_LAST);
    }

    #[test]
    fn rejects_pre_com_and_mta_and_installs_idempotent_win11_mirror_for_sta() {
        // Keep an active MTA on a helper thread to verify uninitialized threads
        // still return E_UNEXPECTED even when an implicit MTA exists.
        let mta_ready = Arc::new((Mutex::new(false), Condvar::new()));
        let mta_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let r2 = Arc::clone(&mta_ready);
        let s2 = Arc::clone(&mta_stop);
        let mta_thread = std::thread::spawn(move || unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            {
                let (lock, cvar) = &*r2;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            {
                let (lock, cvar) = &*s2;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cvar.wait(done).unwrap();
                }
            }
            CoUninitialize();
        });
        {
            let (lock, cvar) = &*mta_ready;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cvar.wait(ready).unwrap();
            }
        }

        std::thread::spawn(|| unsafe {
            // 1. Pre-COM thread returns E_UNEXPECTED and does not install TLS or controller.
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), E_UNEXPECTED);
            let teb = crate::teb::current();
            assert_eq!(
                crate::teb::field::<usize>(teb, ole_tls::RESERVED_FOR_OLE),
                0
            );

            // 2. Explicit MTA returns CO_E_NOT_SUPPORTED.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), CO_E_NOT_SUPPORTED);
            assert_eq!(
                crate::teb::field::<usize>(teb, ole_tls::RESERVED_FOR_OLE),
                0
            );
            CoUninitialize();

            // 3. Classic STA installs 0x30 Win11 CAptCallCtrl mirror at TEB->ReservedForOle+0xb0.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let ctrl1 = read_tls_call_ctrl();
            assert_canonical_mirror(ctrl1, 0);

            // 4. Repeated call returns S_OK and preserves the exact same pointer.
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_eq!(read_tls_call_ctrl(), ctrl1);

            // 5. Guest HeapFree on ProcessView mirror is refused.
            assert_eq!(HeapFree(GetProcessHeap(), 0, ctrl1 as *mut c_void), FALSE);
            assert_canonical_mirror(ctrl1, 0);

            // 6. Nested CoInitializeEx + first CoUninitialize keeps controller live.
            assert_eq!(
                CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                crate::types::S_FALSE
            );
            CoUninitialize();
            assert_eq!(read_tls_call_ctrl(), ctrl1);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_eq!(read_tls_call_ctrl(), ctrl1);

            // 7. Final CoUninitialize clears +0xb0 and retires the controller.
            CoUninitialize();
            assert_eq!(read_tls_call_ctrl(), 0);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), E_UNEXPECTED);

            // 8. New STA generation installs a fresh controller and CleanupTlsOleState clears it.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let ctrl2 = read_tls_call_ctrl();
            assert_canonical_mirror(ctrl2, 0);

            let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            ole_tls::CleanupTlsOleState(tls.add(1));
            assert_eq!(read_tls_call_ctrl(), ctrl2);

            ole_tls::CleanupTlsOleState(tls);
            assert_eq!(
                crate::teb::field::<usize>(teb, ole_tls::RESERVED_FOR_OLE),
                0
            );
            assert!(CALL_CTRL.with(|slot| slot.borrow().is_none()));

            // Re-acquiring while STA is still initialized works cleanly after CleanupTlsOleState.
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let ctrl3 = read_tls_call_ctrl();
            assert_canonical_mirror(ctrl3, 0);

            CoUninitialize();
            let tls3 = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            ole_tls::CleanupTlsOleState(tls3);
        })
        .join()
        .unwrap();

        {
            let (lock, cvar) = &*mta_stop;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        mta_thread.join().unwrap();
    }

    #[test]
    fn resists_tampering_and_never_uses_guest_edited_links_or_ranges() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let teb = crate::teb::current();
            let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            let ctrl_addr = read_tls_call_ctrl();
            assert_canonical_mirror(ctrl_addr, 0);

            // 1. Tamper with mirror fields: bogus _pTopCML (+0x08), hwnd (+0x10),
            //    and widened message range (+0x28..+0x30 = 0..0xffff).
            let raw = ctrl_addr as *mut u8;
            raw.add(0x00).cast::<u32>().write_unaligned(1);
            raw.add(0x08).cast::<usize>().write_unaligned(0xdead_beef);
            raw.add(0x10).cast::<usize>().write_unaligned(0);
            raw.add(0x28).cast::<u32>().write_unaligned(0);
            raw.add(0x2c).cast::<u32>().write_unaligned(0xffff);

            // Out-of-loop BlockFn never dereferences guest-edited +0x08.
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);

            // CoWait pumps using private Rust ranges (DDE only), ignoring guest-widened mirror.
            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!event.is_null());
            let mut index = u32::MAX;
            current_queue().post(MSG {
                message: wm::USER + 0x51,
                ..MSG::default()
            });
            current_queue().post(MSG {
                message: WM_DDE_FIRST,
                ..MSG::default()
            });
            assert_eq!(
                CoWaitForMultipleHandles(0, 5, 1, &event, &mut index),
                RPC_S_CALLPENDING
            );
            let mut peeked = MSG::default();
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), WM_DDE_FIRST, WM_DDE_FIRST, PM_REMOVE),
                FALSE
            );
            assert_eq!(
                PeekMessageW(
                    &mut peeked,
                    null_mut(),
                    wm::USER + 0x51,
                    wm::USER + 0x51,
                    PM_REMOVE
                ),
                TRUE
            );

            // Repeated call keeps the same ptr and restores canonical mirror bytes.
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_eq!(read_tls_call_ctrl(), ctrl_addr);
            assert_canonical_mirror(ctrl_addr, 0);

            // 2. Guest-injected foreign non-null pointer in tls+0xb0 is refused and never dereferenced.
            tls.add(ole_tls::CALL_CTRL_OFFSET)
                .cast::<usize>()
                .write_unaligned(0xcafe_babe);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), CO_E_NOT_SUPPORTED);
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);
            // CoWait continues working cleanly on the private controller despite tampered +0xb0.
            assert_eq!(SetEvent(event), TRUE);
            assert_eq!(CoWaitForMultipleHandles(0, 50, 1, &event, &mut index), S_OK);

            // 3. Clearing tls+0xb0 allows re-publishing the exact same controller mirror.
            tls.add(ole_tls::CALL_CTRL_OFFSET)
                .cast::<usize>()
                .write_unaligned(0);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_eq!(read_tls_call_ctrl(), ctrl_addr);

            // 4. Foreign TEB->ReservedForOle pointer is rejected cleanly.
            let mut fake_tls = [0usize; 64];
            crate::teb::set_field(teb, ole_tls::RESERVED_FOR_OLE, fake_tls.as_mut_ptr());
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), CO_E_NOT_SUPPORTED);
            crate::teb::set_field(teb, ole_tls::RESERVED_FOR_OLE, tls);

            CloseHandle(event);
            CoUninitialize();
            ole_tls::CleanupTlsOleState(tls);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn lazy_cowait_and_explicit_install_share_controller_and_handle_reentry_and_late_drop() {
        // 1. Lazy CoWait without prior InternalSetAptCallCtrlOnTlsIfRequired acquires
        //    the real controller; explicit call inside callback and after sees same ptr,
        //    +0x08 stays 0 (no host ptr), and +0x00 mirrors in_msg_filter.
        struct FilterProbe {
            ctrl_in_pending: AtomicUsize,
            in_filter_flag: AtomicU32,
            top_cml_in_pending: AtomicUsize,
            reinit_on_release: AtomicBool,
            ctrl_after_reinit: AtomicUsize,
        }

        unsafe extern "win64" fn probe_release(this: *mut ComObj<FilterProbe>) -> u32 {
            let reinit = ComObj::inner(this)
                .reinit_on_release
                .swap(false, Ordering::SeqCst);
            let refs = com_release(this);
            if reinit {
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
                let ctrl = read_tls_call_ctrl();
                assert_canonical_mirror(ctrl, 0);
                // Store in thread-local via pointer only if refs > 0; caller keeps a ref.
                if refs > 0 {
                    ComObj::inner(this)
                        .ctrl_after_reinit
                        .store(ctrl, Ordering::SeqCst);
                }
            }
            refs
        }

        unsafe extern "win64" fn probe_pending(
            this: *mut ComObj<FilterProbe>,
            _task: usize,
            _elapsed: u32,
            _context: u32,
        ) -> u32 {
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let ctrl = read_tls_call_ctrl();
            let raw = ctrl as *const u8;
            let st = ComObj::inner(this);
            st.ctrl_in_pending.store(ctrl, Ordering::SeqCst);
            st.in_filter_flag
                .store(raw.add(0x00).cast::<u32>().read_unaligned(), Ordering::SeqCst);
            st.top_cml_in_pending
                .store(raw.add(0x08).cast::<usize>().read_unaligned(), Ordering::SeqCst);
            PENDINGMSG_CANCELCALL as u32
        }

        std::thread::spawn(|| unsafe {
            static VT: OnceLock<[usize; 6]> = OnceLock::new();
            let table = register_vtable_once(&VT, || {
                [
                    0,
                    com_add_ref::<FilterProbe> as *const () as usize,
                    probe_release as *const () as usize,
                    0,
                    0,
                    probe_pending as *const () as usize,
                ]
            });
            let probe = ComObj::new(
                table,
                FilterProbe {
                    ctrl_in_pending: AtomicUsize::new(0),
                    in_filter_flag: AtomicU32::new(0),
                    top_cml_in_pending: AtomicUsize::new(usize::MAX),
                    reinit_on_release: AtomicBool::new(false),
                    ctrl_after_reinit: AtomicUsize::new(0),
                },
            );

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(CoRegisterMessageFilter(probe.cast(), null_mut()), S_OK);

            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            let mut index = u32::MAX;
            current_queue().post(MSG {
                message: WM_DDE_FIRST,
                ..MSG::default()
            });
            assert_eq!(
                CoWaitForMultipleHandles(0, 100, 1, &event, &mut index),
                RPC_E_CALL_CANCELED
            );
            let ctrl_during = ComObj::inner(probe).ctrl_in_pending.load(Ordering::SeqCst);
            assert_ne!(ctrl_during, 0);
            assert_eq!(ComObj::inner(probe).in_filter_flag.load(Ordering::SeqCst), 1);
            assert_eq!(
                ComObj::inner(probe)
                    .top_cml_in_pending
                    .load(Ordering::SeqCst),
                0
            );

            // After MessagePending returns, +0x00 resets to 0 and repeated install keeps same ptr.
            assert_canonical_mirror(ctrl_during, 0);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_eq!(read_tls_call_ctrl(), ctrl_during);

            // Reentrant CoUninitialize -> Filter::Release -> CoInitializeEx(STA gen 2) -> install.
            ComObj::inner(probe)
                .reinit_on_release
                .store(true, Ordering::SeqCst);
            CoUninitialize();
            let ctrl_reinit = ComObj::inner(probe)
                .ctrl_after_reinit
                .load(Ordering::SeqCst);
            assert_ne!(ctrl_reinit, 0);
            assert_eq!(read_tls_call_ctrl(), ctrl_reinit);
            assert_canonical_mirror(ctrl_reinit, 0);

            CloseHandle(event);
            CoUninitialize();
            assert_eq!(com_release(probe), 0);
            let teb = crate::teb::current();
            let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            ole_tls::CleanupTlsOleState(tls);
        })
        .join()
        .unwrap();

        // 2. Late TLS drop: thread exits with active STA + controller without CoUninitialize.
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            assert_ne!(read_tls_call_ctrl(), 0);
        })
        .join()
        .unwrap();
    }
}
