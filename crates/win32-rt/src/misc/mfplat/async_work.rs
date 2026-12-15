//! `IMFAsyncResult`, `MFCreateAsyncResult`, `MFInvokeCallback`, Media Foundation
//! work queues (`MFAllocateWorkQueue`, `MFAllocateSerialWorkQueue`, `MFLockWorkQueue`,
//! `MFUnlockWorkQueue`, `MFPutWorkItem[2]`, `MFPutWorkItemEx[2]`), and scheduled
//! timer work items (`MFScheduleWorkItem[Ex]`, `MFCancelWorkItem`, `MFGetTimerPeriodicity`).
//!
//! Serial work queue FIFO chaining and scheduled timer cancellation are based on
//! Wine 11.23 and 12.0-rc2 `dlls/rtworkq/queue.c` and `dlls/mfplat/queue.c`,
//! Copyright 2019-2020 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::com::{
    com_call_add_ref, com_call_release, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, S_OK,
};
use crate::misc::combase::interface::MethodWatch;

use super::{
    IID_IMFAsyncResult, MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER, MF_E_INVALID_WORKQUEUE,
    MF_E_NOT_FOUND,
};

// ============================================================================
// IMFAsyncResult / MFASYNCRESULT (slots 0..8)
// ============================================================================

/// Public Win64 `MFASYNCRESULT` layout (mfapi.h, 64 bytes):
/// `+0x00` vtbl, `+0x08` OVERLAPPED (32B), `+0x28` pCallback, `+0x30` hrStatusResult,
/// `+0x34` dwBytesTransferred, `+0x38` hEvent.
#[repr(C)]
struct MfAsyncResultHeader {
    vtbl: *const usize,
    overlapped: std::cell::UnsafeCell<[u8; 32]>,
    p_callback: usize,
    hr_status_result: AtomicI32,
    dw_bytes_transferred: AtomicU32,
    h_event: AtomicUsize,
}

const _: () = assert!(std::mem::size_of::<MfAsyncResultHeader>() == 64);

/// An asynchronous bridge may already own the guest's state reference. Keep
/// that lease rather than retaining a raw pointer across guest callbacks.
pub(in crate::misc) trait StateLease: Send + Sync {
    fn as_unknown(&self) -> *mut c_void;
    unsafe fn copy_to(&self, out: *mut *mut c_void) -> HRESULT;
}

enum ResultState {
    Direct(ComPtr),
    Leased(Arc<dyn StateLease>),
}

#[repr(C)]
struct AsyncResultObj {
    /// Exact public `MFASYNCRESULT` prefix so callers casting `IMFAsyncResult*` to
    /// `MFASYNCRESULT*` observe the documented Windows offsets.
    pub_hdr: MfAsyncResultHeader,
    refs: AtomicU32,
    callback: Option<CallbackRef>,
    state: Option<ResultState>,
    // Only the object can be rebound. An Arc pins it while GetObject calls
    // guest AddRef without holding the mutex across an external call.
    inner: Mutex<Option<Arc<ComPtr>>>,
    extension: OnceLock<Box<dyn std::any::Any + Send + Sync>>,
    // Released after all COM references and operation state.
    _platform_lock: crate::misc::rtworkq::AsyncResultLock,
}

impl Drop for AsyncResultObj {
    fn drop(&mut self) {
        // Guest releases run before closing the event, with no mutex held.
        drop(self.inner.get_mut().unwrap_or_else(|e| e.into_inner()).take());
        drop(self.callback.take());
        drop(self.state.take());
        let event = self.pub_hdr.h_event.swap(0, Ordering::AcqRel) as HANDLE;
        // hEvent is guest-writable. Don't consume a file, thread, or
        // other unrelated object if an invalid result was supplied.
        if !event.is_null() && crate::handles::get_as::<crate::handles::Event>(event).is_some() {
            unsafe { crate::kernel32::threads::CloseHandle(event) };
        }
    }
}

/// Private Begin/End operation state lives exactly as long as the result.
/// The caller holds a reference to the result for the lifetime of the borrow.
pub(in crate::misc) unsafe fn async_extension<'a>(
    result: *mut c_void,
) -> Option<&'a OnceLock<Box<dyn std::any::Any + Send + Sync>>> {
    let obj = result.cast::<AsyncResultObj>();
    if obj.is_null() || !obj.is_aligned() {
        return None;
    }
    let address = (result as usize).checked_add(OVERLAPPED_OFFSET)?;
    let live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&address) || (*obj).pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return None;
    }
    Some(&(*obj).extension)
}

pub(in crate::misc) fn valid_result_out(this: usize, out: *mut *mut c_void) -> bool {
    let start = out as usize;
    start != 0
        && (start.saturating_add(8) <= this
            || start >= this.saturating_add(std::mem::size_of::<AsyncResultObj>()))
        && crate::kernel32::memory::inaccessible(start, 8, true).is_none()
}

unsafe extern "win64" fn async_res_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !valid_result_out(this, ppv) {
        return E_POINTER;
    }
    let iid = if crate::kernel32::memory::inaccessible(riid as usize, 16, false).is_none() {
        read_guid(riid)
    } else {
        None
    };
    write_null_out(ppv);
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let Some(g) = iid else {
        return E_POINTER;
    };
    if g == IID_IUnknown || g == IID_IMFAsyncResult {
        std::ptr::write_unaligned(ppv, pin.into_raw());
        return S_OK;
    }
    warn_qi_failed_once("IMFAsyncResult", &g);
    E_NOINTERFACE
}

unsafe extern "win64" fn async_res_add_ref(this: usize) -> u32 {
    let Some(address) = this.checked_add(OVERLAPPED_OFFSET) else { return 0 };
    let live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&address) {
        return 0;
    }
    let r = &*(this as *const AsyncResultObj);
    if r.pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return 0;
    }
    r.refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        if n == 0 { None } else { n.checked_add(1) }
    }).map_or(0, |n| n + 1)
}

unsafe extern "win64" fn async_res_release(this: usize) -> u32 {
    let Some(address) = this.checked_add(OVERLAPPED_OFFSET) else { return 0 };
    let mut live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&address) {
        return 0;
    }
    let r = &*(this as *const AsyncResultObj);
    if r.pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return 0;
    }
    let Ok(prev) = r.refs.fetch_update(Ordering::Release, Ordering::Relaxed, |n| n.checked_sub(1)) else {
        return 0;
    };
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        live.remove(&address);
        drop(live); // State and callback Release may reenter this registry.
        drop(Box::from_raw(this as *mut AsyncResultObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn async_res_get_state(this: usize, out: *mut *mut c_void) -> HRESULT {
    if !valid_result_out(this, out) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let state = {
        let r = &*pin.as_ptr().cast::<AsyncResultObj>();
        match &r.state {
            Some(ResultState::Leased(lease)) => Ok(Arc::clone(lease)),
            Some(ResultState::Direct(state)) => Err(state.as_ptr()),
            None => return E_POINTER,
        }
    };
    match state {
        Ok(lease) => lease.copy_to(out),
        Err(ptr) => {
            if com_call_add_ref(ptr) == 0 {
                return E_POINTER;
            }
            if !valid_result_out(this, out) {
                com_call_release(ptr);
                return E_POINTER;
            }
            out.write_unaligned(ptr);
            S_OK
        }
    }
}

unsafe extern "win64" fn async_res_get_status(this: usize) -> HRESULT {
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let r = &*pin.as_ptr().cast::<AsyncResultObj>();
    r.pub_hdr.hr_status_result.load(Ordering::Acquire)
}

unsafe extern "win64" fn async_res_set_status(this: usize, hr: HRESULT) -> HRESULT {
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let r = &*pin.as_ptr().cast::<AsyncResultObj>();
    r.pub_hdr.hr_status_result.store(hr, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn async_res_get_object(this: usize, out: *mut *mut c_void) -> HRESULT {
    if !valid_result_out(this, out) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let object = {
        let r = &*pin.as_ptr().cast::<AsyncResultObj>();
        r.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    };
    let Some(object) = object else {
        return E_POINTER;
    };
    if com_call_add_ref(object.as_ptr()) == 0 {
        return E_POINTER;
    }
    if !valid_result_out(this, out) {
        com_call_release(object.as_ptr());
        return E_POINTER;
    }
    out.write_unaligned(object.as_ptr());
    S_OK
}

unsafe extern "win64" fn async_res_get_state_no_add_ref(this: usize) -> *mut c_void {
    let Some(pin) = pin_native_result(this as *mut c_void) else {
        return std::ptr::null_mut();
    };
    let state = {
        let r = &*pin.as_ptr().cast::<AsyncResultObj>();
        match &r.state {
            Some(ResultState::Leased(lease)) => Ok(Arc::clone(lease)),
            Some(ResultState::Direct(state)) => Err(state.as_ptr()),
            None => return std::ptr::null_mut(),
        }
    };
    match state {
        Ok(lease) => lease.as_unknown(),
        Err(ptr) => ptr,
    }
}

fn async_result_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            async_res_qi as *const () as usize,
            async_res_add_ref as *const () as usize,
            async_res_release as *const () as usize,
            async_res_get_state as *const () as usize,
            async_res_get_status as *const () as usize,
            async_res_set_status as *const () as usize,
            async_res_get_object as *const () as usize,
            async_res_get_state_no_add_ref as *const () as usize,
        ])
    })
}

/// Internal helper: bind an `IUnknown*` (takes an AddRef) onto one of our `AsyncResultObj`s.
pub(super) unsafe fn async_result_set_object(async_res: *mut c_void, obj: *mut c_void) -> bool {
    let Some(pin) = pin_native_result(async_res) else {
        return false;
    };
    let object = ComPtr::retain(obj).map(Arc::new);
    let old = {
        let r = &*pin.as_ptr().cast::<AsyncResultObj>();
        let mut stored = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *stored, object)
    };
    drop(old);
    true
}

fn has_readable_vtable(ptr: *mut c_void, slots: usize) -> Option<*const usize> {
    if ptr.is_null() {
        return None;
    }
    let vt = crate::crash::read_u64(ptr as usize as u64)? as usize;
    if vt == 0 {
        return None;
    }
    let mut table = [0u8; 40];
    let len = slots.checked_mul(std::mem::size_of::<usize>())?;
    if len < 24 || len > table.len() || !crate::crash::safe_read(vt as u64, &mut table[..len]) {
        return None;
    }
    let add_ref = usize::from_ne_bytes(table[8..16].try_into().unwrap());
    let release = usize::from_ne_bytes(table[16..24].try_into().unwrap());
    if add_ref == 0 || release == 0 {
        return None;
    }
    Some(vt as *const usize)
}

unsafe fn retain_foreign_com(ptr: *mut c_void) -> Option<ComPtr> {
    let vt = has_readable_vtable(ptr, 3)?;
    if vt == async_result_vtable().as_ptr() || is_live_native_result(ptr) {
        return None;
    }
    let watch = MethodWatch::capture(ptr, [1, 2]).ok()?;
    let add = watch.target(1).ok()?;
    if add == async_res_add_ref as *const () as usize
        || watch.target(2).ok()? == async_res_release as *const () as usize
        || is_live_native_result(ptr)
    {
        return None;
    }
    if crate::call_guest8(add, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
        return None;
    }
    watch.target(2).ok()?;
    ComPtr::from_raw(ptr)
}

// Pin the callback object, its vtable, and the exact IMFAsyncCallback slots
// ([1, 2, 3, 4], or [1, 2, 4] when optional GetParameters is NULL/E_NOTIMPL).
enum CallbackWatch {
    WithParams(MethodWatch<4>),
    WithoutParams(MethodWatch<3>),
}

impl CallbackWatch {
    unsafe fn capture_foreign(ptr: *mut c_void) -> Option<Self> {
        let vt = has_readable_vtable(ptr, 5)?;
        if vt == async_result_vtable().as_ptr() || is_live_native_result(ptr) {
            return None;
        }
        let watch = match MethodWatch::capture(ptr, [1, 2, 3, 4]) {
            Ok(watch) => Self::WithParams(watch),
            Err(E_NOTIMPL) => Self::WithoutParams(MethodWatch::capture(ptr, [1, 2, 4]).ok()?),
            Err(_) => return None,
        };
        // Reject forged or concurrently swapped native AsyncResultObj vtables.
        if watch.target(1).ok()? == async_res_add_ref as *const () as usize
            || watch.target(2).ok()? == async_res_release as *const () as usize
            || is_live_native_result(ptr)
        {
            return None;
        }
        Some(watch)
    }

    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        match self {
            Self::WithParams(watch) => watch.target(slot),
            Self::WithoutParams(watch) => {
                if slot == 3 {
                    Err(E_NOTIMPL)
                } else {
                    watch.target(slot)
                }
            }
        }
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        self.target(1)?;
        self.target(2)?;
        if matches!(self, Self::WithParams(_)) {
            self.target(3)?;
        }
        self.target(4)?;
        Ok(())
    }
}

// Guest AddRef, GetParameters and Invoke can all replace or revoke the
// callback's allocation or vtable. Pin the original MethodWatch across
// retain, reacquire, GetParameters, Invoke and Drop (including cross-thread
// worker cleanup).
struct CallbackRef {
    ptr: usize,
    watch: Arc<CallbackWatch>,
}

impl CallbackRef {
    unsafe fn retain(ptr: *mut c_void) -> Option<Self> {
        let watch = CallbackWatch::capture_foreign(ptr)?;
        Self::retain_watched(ptr, Arc::new(watch))
    }

    unsafe fn retain_watched(ptr: *mut c_void, watch: Arc<CallbackWatch>) -> Option<Self> {
        if ptr.is_null() || is_live_native_result(ptr) {
            return None;
        }
        watch.validate().ok()?;
        let add = watch.target(1).ok()?;
        if crate::call_guest8(add, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return None;
        }
        let callback = Self { ptr: ptr as usize, watch };
        callback.watch.validate().ok()?;
        Some(callback)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.ptr as *mut c_void
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        self.watch.validate()
    }

    unsafe fn get_parameters(&self, flags: &mut u32, queue: &mut u32) -> Result<HRESULT, HRESULT> {
        self.watch.validate()?;
        let get = match self.watch.target(3) {
            Ok(get) => get,
            Err(E_NOTIMPL) => return Ok(E_NOTIMPL),
            Err(hr) => return Err(hr),
        };
        let hr = crate::call_guest8(
            get,
            self.ptr as u64,
            flags as *mut u32 as u64,
            queue as *mut u32 as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        self.watch.validate()?;
        Ok(hr)
    }

    unsafe fn preferred_queue(&self) -> Result<u32, HRESULT> {
        let mut flags = 0u32;
        let mut queue = 0u32;
        let hr = self.get_parameters(&mut flags, &mut queue)?;
        if hr >= 0 && (is_standard_queue(queue) || lookup_queue(queue).is_some()) {
            Ok(queue)
        } else {
            Ok(MFASYNC_CALLBACK_QUEUE_STANDARD)
        }
    }

    unsafe fn invoke(&self, delivered: *mut c_void) -> HRESULT {
        if let Err(hr) = self.watch.validate() {
            return hr;
        }
        match self.watch.target(4) {
            Ok(invoke) => crate::call_guest8(
                invoke,
                self.ptr as u64,
                delivered as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT,
            Err(hr) => hr,
        }
    }
}

impl Drop for CallbackRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.watch.target(2) {
                crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

fn acquire_event(
    has_callback: bool,
    event: usize,
) -> Result<Option<Arc<crate::handles::Event>>, HRESULT> {
    if event == 0 {
        return Ok(None);
    }
    let object = crate::handles::get_as::<crate::handles::Event>(event as HANDLE);
    if !has_callback && object.is_none() {
        return Err(super::E_HANDLE);
    }
    // The worker keeps only the object, so check the handle's grant
    // here, before dispatch loses the distinction between duplicates.
    if object.is_some() {
        crate::handles::event_access(event as HANDLE, crate::handles::EVENT_MODIFY_STATE)
            .map_err(|code| (0x8007_0000 | code) as HRESULT)?;
    }
    Ok(object)
}

/// A queued callback and any event are pinned before guest code can close
/// a handle or release the last external reference. Dispatch never relies
/// on the handle still referring to the same object.
struct AsyncTarget {
    callback: Option<CallbackRef>,
    event: Option<Arc<crate::handles::Event>>,
}

impl AsyncTarget {
    unsafe fn reacquire_native(
        callback: Option<(usize, Arc<CallbackWatch>)>,
        event: usize,
    ) -> Result<Self, HRESULT> {
        let event = acquire_event(callback.is_some(), event)?;
        let callback = match callback {
            None => None,
            Some((ptr, watch)) => {
                let Some(cb) = CallbackRef::retain_watched(ptr as *mut c_void, watch) else {
                    return Err(E_INVALIDARG);
                };
                Some(cb)
            }
        };
        if callback.is_none() && event.is_none() {
            return Err(E_INVALIDARG);
        }
        Ok(Self { callback, event })
    }

    unsafe fn invoke(self, delivered: *mut c_void) -> HRESULT {
        let mut hr = S_OK;
        if let Some(callback) = self.callback {
            hr = callback.invoke(delivered);
        }
        if let Some(event) = self.event {
            event.set();
        }
        hr
    }
}

enum AcquiredResult {
    Reply(Arc<ReplyGate>),
    Ready {
        result: Option<ComPtr>,
        target: AsyncTarget,
    },
}

/// Pin a native `AsyncResultObj` before dereferencing it, or validate and
/// optionally retain a foreign guest `MFASYNCRESULT` without calling untrusted
/// methods on invalid pointers or forged native vtables.
unsafe fn acquire_result_and_target(
    p_result: *mut c_void,
    require_result_pin: bool,
    intercept_reply: bool,
) -> Result<AcquiredResult, HRESULT> {
    if p_result.is_null() {
        return Err(E_INVALIDARG);
    }
    if let Some(pin) = pin_native_result(p_result) {
        if intercept_reply {
            if let Some(gate) = pinned_reply_gate(&pin) {
                drop(pin);
                return Ok(AcquiredResult::Reply(gate));
            }
        }
        let (held_callback, event_handle) = {
            let r = &*pin.as_ptr().cast::<AsyncResultObj>();
            let held_callback = r.callback.as_ref().map(|cb| (cb.ptr, Arc::clone(&cb.watch)));
            // Wine 12.0-rc2 dlls/mfplat/tests/mfplat.c, test_MFInvokeCallback:
            // a native result with a callback owns hEvent but doesn't signal it.
            let event_handle = if held_callback.is_none() {
                r.pub_hdr.h_event.load(Ordering::Acquire)
            } else {
                0
            };
            (held_callback, event_handle)
        };
        // Keep `pin` alive across callback AddRef so reentrant or concurrent
        // Release cannot free `AsyncResultObj` or its held callback, and
        // revalidate the original native result callback watch before reacquiring.
        let target = AsyncTarget::reacquire_native(held_callback, event_handle)?;
        let result = if require_result_pin || target.callback.is_some() {
            Some(pin)
        } else {
            drop(pin);
            None
        };
        return Ok(AcquiredResult::Ready { result, target });
    }
    // Reject native results whose vtable was overwritten rather than falling
    // through to the foreign guest path.
    if is_live_native_result(p_result) {
        return Err(E_INVALIDARG);
    }

    // Preserve the runtime's completion notification for foreign guest
    // MFASYNCRESULT implementations that supply both fields.
    let mut hdr = [0u8; 64];
    if !crate::crash::safe_read(p_result as usize as u64, &mut hdr) {
        return Err(E_INVALIDARG);
    }
    let vt = usize::from_ne_bytes(hdr[0..8].try_into().unwrap()) as *const usize;
    if vt == async_result_vtable().as_ptr() {
        return Err(E_INVALIDARG);
    }
    if !vt.is_null() && has_readable_vtable(p_result, 3).is_none() {
        return Err(E_INVALIDARG);
    }
    let callback_ptr = usize::from_le_bytes(hdr[0x28..0x30].try_into().unwrap());
    let event_handle = usize::from_le_bytes(hdr[0x38..0x40].try_into().unwrap());
    let event = acquire_event(callback_ptr != 0, event_handle)?;
    if callback_ptr == 0 && event.is_none() {
        return Err(E_INVALIDARG);
    }
    let callback_watch = if callback_ptr == 0 {
        None
    } else {
        let Some(watch) = CallbackWatch::capture_foreign(callback_ptr as *mut c_void) else {
            return Err(E_INVALIDARG);
        };
        Some(Arc::new(watch))
    };
    let need_pin = require_result_pin || callback_ptr != 0;
    let result = if need_pin {
        let Some(pin) = retain_foreign_com(p_result) else {
            return Err(E_INVALIDARG);
        };
        Some(pin)
    } else {
        None
    };
    let callback = match callback_watch {
        None => None,
        Some(watch) => {
            let Some(cb) = CallbackRef::retain_watched(callback_ptr as *mut c_void, watch) else {
                return Err(E_INVALIDARG);
            };
            Some(cb)
        }
    };
    Ok(AcquiredResult::Ready {
        result,
        target: AsyncTarget { callback, event },
    })
}

/// Read the MFASYNCRESULT targets using unaligned-safe access. Native results
/// are pinned across dereference and callback retention.
unsafe fn extract_async_target(async_res: *mut c_void) -> Result<AsyncTarget, HRESULT> {
    match acquire_result_and_target(async_res, false, false)? {
        AcquiredResult::Ready { result, target } => {
            drop(result);
            Ok(target)
        }
        AcquiredResult::Reply(_) => Err(E_INVALIDARG),
    }
}

pub(in crate::misc) unsafe fn validate_target(result: *mut c_void) -> Result<(), HRESULT> {
    match acquire_result_and_target(result, true, false)? {
        AcquiredResult::Ready { result, target } => {
            drop(target);
            drop(result);
            Ok(())
        }
        AcquiredResult::Reply(_) => Err(E_INVALIDARG),
    }
}

pub(super) unsafe fn create_async_result(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    create_result(punk_object, p_callback, || ComPtr::retain(punk_state).map(ResultState::Direct), pp_async_result)
}

pub(in crate::misc) unsafe fn create_leased_result(
    object: *mut c_void,
    callback: *mut c_void,
    state: Option<Arc<dyn StateLease>>,
    out: *mut *mut c_void,
) -> HRESULT {
    create_result(object, callback, || state.map(ResultState::Leased), out)
}

unsafe fn create_result(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    state: impl FnOnce() -> Option<ResultState>,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    if pp_async_result.is_null() {
        return E_INVALIDARG;
    }
    if crate::kernel32::memory::inaccessible(pp_async_result as usize, 8, true).is_some() {
        return E_POINTER;
    }
    write_null_out(pp_async_result);
    let platform_lock = match crate::misc::rtworkq::AsyncResultLock::acquire() {
        Ok(lock) => lock,
        Err(hr) => return hr,
    };
    let obj = Box::new(AsyncResultObj {
        pub_hdr: MfAsyncResultHeader {
            vtbl: async_result_vtable().as_ptr(),
            overlapped: std::cell::UnsafeCell::new([0u8; 32]),
            p_callback: p_callback as usize,
            hr_status_result: AtomicI32::new(S_OK),
            dw_bytes_transferred: AtomicU32::new(0),
            h_event: AtomicUsize::new(0),
        },
        refs: AtomicU32::new(1),
        callback: if p_callback.is_null() {
            None
        } else if let Some(cb) = CallbackRef::retain(p_callback) {
            Some(cb)
        } else {
            return E_INVALIDARG;
        },
        state: state(),
        inner: Mutex::new(ComPtr::retain(punk_object).map(Arc::new)),
        extension: OnceLock::new(),
        _platform_lock: platform_lock,
    });
    if obj.callback.as_ref().is_some_and(|cb| cb.validate().is_err()) {
        return E_INVALIDARG;
    }
    if !valid_result_out(&*obj as *const _ as usize, pp_async_result) {
        return E_POINTER;
    }
    {
        let mut live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
        if live.try_reserve(1).is_err() {
            drop(live);
            return crate::types::E_OUTOFMEMORY;
        }
        live.insert(std::ptr::addr_of!(obj.pub_hdr.overlapped) as usize);
    }
    std::ptr::write_unaligned(pp_async_result, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// An ordinary OVERLAPPED need not be embedded in an MFASYNCRESULT. Index
// only results we allocated, keyed by the address of the public overlapped
// field. Never dereference adjacent bytes supplied by an arbitrary I/O
// caller in order to discover whether it supplied a result object.
fn live_overlapped_results() -> &'static Mutex<std::collections::HashSet<usize>> {
    static LIVE: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

pub(in crate::misc) fn is_live_native_result(result: *mut c_void) -> bool {
    let Some(address) = (result as usize).checked_add(OVERLAPPED_OFFSET) else {
        return false;
    };
    live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner()).contains(&address)
}

/// The caller holds a native result pin. Use the private reference rather
/// than the callback field in the guest-writable MFASYNCRESULT prefix.
pub(in crate::misc) unsafe fn result_targets(result: &ComPtr, callback: *mut c_void) -> bool {
    let Some(pin) = pin_native_result(result.as_ptr()) else {
        return false;
    };
    let obj = &*pin.as_ptr().cast::<AsyncResultObj>();
    obj.callback.as_ref().is_some_and(|held| held.as_ptr() == callback)
}

/// Pin while indexed, before dereferencing any guest-supplied result. Final
/// release removes the entry under this mutex before freeing the allocation.
pub(in crate::misc) unsafe fn pin_native_result(result: *mut c_void) -> Option<ComPtr> {
    let address = (result as usize).checked_add(OVERLAPPED_OFFSET)?;
    let live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&address) {
        return None;
    }
    let obj = &*result.cast::<AsyncResultObj>();
    if obj.pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return None;
    }
    obj.refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        if n == 0 { None } else { n.checked_add(1) }
    }).ok()?;
    ComPtr::from_raw(result)
}

const OVERLAPPED_OFFSET: usize = std::mem::offset_of!(MfAsyncResultHeader, overlapped);
const _: () = assert!(OVERLAPPED_OFFSET == 8);
const _: () = assert!(std::mem::offset_of!(MfAsyncResultHeader, hr_status_result) == 0x30);
const _: () = assert!(std::mem::offset_of!(MfAsyncResultHeader, dw_bytes_transferred) == 0x34);

// A completion capture runs before the kernel publishes OVERLAPPED.Internal.
// Hold the live table only across native atomic operations. Final Release
// removes the address under this same mutex before freeing the allocation.
// No guest vtable calls or queue operations are permitted in this section.
pub(in crate::misc) fn capture_io_result(
    overlapped: usize,
    hr: HRESULT,
    bytes: u32,
) -> Option<ComPtr> {
    let live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&overlapped) {
        return None;
    }
    let ptr = overlapped.checked_sub(OVERLAPPED_OFFSET)? as *mut AsyncResultObj;
    let obj = unsafe { &*ptr };
    if obj.pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return None;
    }
    obj.refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |refs| {
            if refs == 0 { None } else { refs.checked_add(1) }
        })
        .ok()?;
    obj.pub_hdr.dw_bytes_transferred.store(bytes, Ordering::Relaxed);
    obj.pub_hdr.hr_status_result.store(hr, Ordering::Release);
    unsafe { ComPtr::from_raw(ptr.cast()) }
}

// The capture already owns an AddRef. Submit it directly so neither
// GetParameters nor a guest AddRef runs on the I/O completion thread.
pub(in crate::misc) fn dispatch_io_result(
    queue: u32,
    generation: u64,
    result: ComPtr,
    on_done: Box<dyn FnOnce() + Send>,
) -> HRESULT {
    let Some(q) = lookup_queue(queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    if crate::misc::rtworkq::active_generation() != Some(generation) {
        return super::MF_E_SHUTDOWN;
    }
    q.enqueue_item(QueuedWorkItem {
        queue_id: queue,
        result,
        target: None,
        reply: None,
        submitted: Instant::now(),
        priority: 0,
        on_start: None,
        on_done: Some(on_done),
    })
}

/// Exported `MFInvokeCallback(IMFAsyncResult *pAsyncResult)`:
/// Per Microsoft Learn, dispatches the callback asynchronously on the work queue requested
/// by `IMFAsyncCallback::GetParameters` (defaulting to `MFASYNC_CALLBACK_QUEUE_STANDARD`),
/// or signals `MFASYNCRESULT::hEvent` when no callback is present.
pub(super) unsafe fn invoke_callback(p_async_result: *mut c_void) -> HRESULT {
    invoke_at_priority(p_async_result, 0, None)
}

pub(in crate::misc) unsafe fn invoke_at_priority(
    p_async_result: *mut c_void,
    priority: i32,
    generation: Option<u64>,
) -> HRESULT {
    // Direct MF calls can also be used before startup. Once there is an
    // active session, capture it before guest AddRef and GetParameters.
    let current = crate::misc::rtworkq::active_generation();
    if generation.is_some() && generation != current {
        return super::MF_E_SHUTDOWN;
    }
    let generation = current;
    if p_async_result.is_null() {
        return E_POINTER;
    }
    let (result, target) = match acquire_result_and_target(p_async_result, false, true) {
        // An acknowledgement must bypass the queue it unblocks.
        Ok(AcquiredResult::Reply(gate)) => return gate.signal(REPLY_RECEIVED),
        Ok(AcquiredResult::Ready { result, target }) => (result, target),
        Err(hr) => return hr,
    };
    if let Some(callback) = target.callback.as_ref() {
        let Some(result) = result else {
            return E_INVALIDARG;
        };
        // GetParameters may name a private queue. Pin it before the
        // guest's Release can free its last reference, as Wine does in
        // invoke_async_callback. A stale preference uses the default queue.
        let requested = match callback.preferred_queue() {
            Ok(q) => q,
            Err(hr) => {
                drop(target);
                drop(result);
                return hr;
            }
        };
        let queue_id = if crate::misc::rtworkq::RtwqLockWorkQueue(requested) >= 0 {
            requested
        } else {
            MFASYNC_CALLBACK_QUEUE_STANDARD
        };
        let hr = match lookup_queue(queue_id) {
            Some(q) => enqueue_acquired_on_queue(
                q,
                queue_id,
                priority,
                result,
                target,
                None,
                None,
                generation,
            ),
            None => {
                drop(target);
                drop(result);
                MF_E_INVALID_WORKQUEUE
            }
        };
        crate::misc::rtworkq::RtwqUnlockWorkQueue(queue_id);
        hr
    } else if let Some(event) = target.event {
        drop(result);
        event.set();
        S_OK
    } else {
        E_INVALIDARG
    }
}

// ============================================================================
// Media Foundation Work Queues
// ============================================================================

pub(in crate::misc) const MULTITHREADED_MAX_WORKERS: usize = 8;

pub(in crate::misc) struct WorkerApartment(bool);

impl WorkerApartment {
    pub(in crate::misc) fn enter() -> Self {
        let hr = unsafe { crate::misc::ole32::CoInitializeEx(std::ptr::null_mut(), 0) };
        Self(hr >= 0)
    }
}

impl Drop for WorkerApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { crate::misc::ole32::CoUninitialize() };
        }
    }
}

fn spawn_mf_worker(body: Box<dyn FnOnce() -> u32 + Send>) -> bool {
    crate::thread::spawn(body, 256 * 1024, false, false).is_ok()
}

struct QueuedWorkItem {
    queue_id: u32,
    // Joined I/O is captured without guest calls, so it resolves the
    // callback on its worker. Normal items own the target from submission.
    // Drop `target` before `result` if an unrun item is discarded.
    target: Option<AsyncTarget>,
    result: ComPtr,
    reply: Option<SerialReply>,
    submitted: Instant,
    priority: i32,
    on_start: Option<Box<dyn FnOnce() -> HRESULT + Send>>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
}

struct WorkQueueInner {
    items: VecDeque<QueuedWorkItem>,
    closed: bool,
    /// Workers whose OS thread creation succeeded and have not yet exited.
    live_workers: usize,
    /// Workers whose OS thread creation is currently in flight.
    spawning_workers: usize,
    finishing_workers: usize,
    idle_workers: usize,
    long_running_workers: usize,
    blocked_workers: usize,
    max_workers: usize,
}

fn push_by_priority(items: &mut VecDeque<QueuedWorkItem>, item: QueuedWorkItem) {
    // Windows threadpool callback priorities have three classes.
    if items.is_empty() || item.priority.signum() <= items.back().unwrap().priority.signum() {
        items.push_back(item);
        return;
    }
    let pos = items
        .iter()
        .position(|existing| existing.priority.signum() < item.priority.signum())
        .unwrap_or(items.len());
    items.insert(pos, item);
}

// A window work queue must wake for both work submissions and Win32
// messages. Use an auto-reset event so messages require no polling and a
// submission between checking the FIFO and entering the wait cannot be lost.
struct WindowWake(usize);

impl WindowWake {
    unsafe fn create() -> Result<Self, HRESULT> {
        let event = crate::kernel32::threads::CreateEventW(
            std::ptr::null_mut(), 0, 0, std::ptr::null(),
        );
        if event.is_null() {
            return Err(E_FAIL);
        }
        Ok(Self(event as usize))
    }

    fn wait(&self) {
        use crate::user32::message::{MsgWaitForMultipleObjectsEx, QS_ALLINPUT};
        let event = self.0 as HANDLE;
        const MWMO_INPUTAVAILABLE: u32 = 4;
        unsafe {
            MsgWaitForMultipleObjectsEx(1, &event, crate::types::INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    fn dispatch_messages(&self) {
        use crate::user32::message::{DispatchMessageW, PeekMessageW, TranslateMessage, PM_REMOVE};
        use crate::user32::MSG;
        let mut message = MSG::default();
        // Give callbacks a turn even if the message queue stays busy.
        for _ in 0..32 {
            unsafe {
                if PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for WindowWake {
    fn drop(&mut self) {
        unsafe { crate::kernel32::threads::CloseHandle(self.0 as HANDLE) };
    }
}

thread_local! {
    // The worker closure pins this queue for the entire thread lifetime. Compare
    // pool identities, not IDs: a restart can reuse a system queue number.
    static WORKER_POOL: std::cell::Cell<*const WorkQueue> = const { std::cell::Cell::new(std::ptr::null()) };
    static BLOCK_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct WorkQueue {
    window: Option<WindowWake>,
    inner: Mutex<WorkQueueInner>,
    cv: Condvar,
    /// Signaled whenever an in-flight initial worker creation completes or the queue closes.
    spawn_cv: Condvar,
}

impl WorkQueue {
    fn new(max_workers: usize) -> Arc<Self> {
        Self::create(max_workers, None)
    }

    fn create(max_workers: usize, window: Option<WindowWake>) -> Arc<Self> {
        Arc::new(Self {
            window,
            inner: Mutex::new(WorkQueueInner {
                items: VecDeque::new(),
                closed: false,
                live_workers: 0,
                spawning_workers: 0,
                finishing_workers: 0,
                idle_workers: 0,
                long_running_workers: 0,
                blocked_workers: 0,
                max_workers: max_workers.max(1),
            }),
            cv: Condvar::new(),
            spawn_cv: Condvar::new(),
        })
    }

    fn notify(&self, all: bool) {
        if let Some(window) = &self.window {
            unsafe { crate::kernel32::threads::SetEvent(window.0 as HANDLE) };
        } else if all {
            self.cv.notify_all();
        } else {
            self.cv.notify_one();
        }
    }

    fn make_worker_body(self: &Arc<Self>) -> Box<dyn FnOnce() -> u32 + Send> {
        let q = Arc::clone(self);
        Box::new(move || {
            WORKER_POOL.set(Arc::as_ptr(&q));
            let apartment = WorkerApartment::enter();
            'worker: loop {
                if let Some(window) = &q.window {
                    window.dispatch_messages();
                }
                let next = {
                    let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        // A spare standard worker must retire before taking
                        // more work once the original callback is unblocked.
                        let surplus = st.live_workers > st.max_workers + st.blocked_workers;
                        if st.spawning_workers == 0 && surplus && st.max_workers == 1 {
                            st.live_workers -= 1;
                            st.finishing_workers += 1;
                            break None;
                        }
                        if let Some(front) = st.items.front() {
                            let priority = front.priority.signum();
                            let ready = st.items.iter()
                                .take_while(|item| item.priority.signum() == priority)
                                .map(|item| (item.queue_id, item.submitted));
                            let index = crate::misc::rtworkq::deadline_index(ready);
                            let item = st.items.remove(index).unwrap();
                            let long_running = st.max_workers > 1
                                && crate::misc::rtworkq::long_running(item.queue_id);
                            if long_running {
                                st.long_running_workers += 1;
                            }
                            break Some((item, long_running));
                        }
                        if st.spawning_workers == 0 && (st.closed || surplus) {
                            st.live_workers = st.live_workers.saturating_sub(1);
                            st.finishing_workers += 1;
                            break None;
                        }
                        if let Some(window) = &q.window {
                            drop(st);
                            window.wait();
                            continue 'worker;
                        }
                        st.idle_workers += 1;
                        st = q.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        st.idle_workers = st.idle_workers.saturating_sub(1);
                    }
                };
                let Some((item, long_running)) = next else {
                    break;
                };
                unsafe {
                    let result = item.result.as_ptr();
                    let priority = if let Some(setup) = item.on_start {
                        // Internal control items set the result's status just
                        // before dispatching the completion callback.
                        let _ = async_res_set_status(result as usize, setup());
                        None
                    } else {
                        crate::misc::rtworkq::scoped_worker_priority(item.queue_id)
                    };
                    let delivered = item.reply.as_ref().map_or(result, |r| r.token.as_ptr());
                    let target = item.target.or_else(|| extract_async_target(result).ok());
                    if let Some(target) = target {
                        let _ = target.invoke(delivered);
                    }
                    drop(priority);
                    drop(item.result);
                }
                if long_running {
                    let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.long_running_workers -= 1;
                }
                if let Some(on_done) = item.on_done {
                    on_done();
                }
                // A callback that forgot to unblock cannot leak its spare
                // worker into the next callback or platform generation.
                q.finish_block();
            }
            drop(apartment);
            WORKER_POOL.set(std::ptr::null());
            let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.finishing_workers -= 1;
            q.spawn_cv.notify_all();
            0
        })
    }

    fn enqueue_item(self: &Arc<Self>, item: QueuedWorkItem) -> HRESULT {
        self.enqueue_item_with(item, spawn_mf_worker)
    }

    fn finish_block(&self) {
        if BLOCK_DEPTH.replace(0) != 0 {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.blocked_workers -= 1;
            self.notify(true);
        }
    }

    fn block(self: &Arc<Self>) -> HRESULT {
        let depth = BLOCK_DEPTH.get();
        if depth != 0 {
            let Some(next) = depth.checked_add(1) else { return E_FAIL };
            BLOCK_DEPTH.set(next);
            return S_OK;
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // An in-flight spawn may still fail. Do not count it as a worker
        // that can make progress while this callback waits.
        while st.spawning_workers != 0 && !st.closed {
            st = self.spawn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.closed {
            return super::MF_E_SHUTDOWN;
        }
        if st.blocked_workers + 1 >= st.live_workers {
            if st.live_workers >= MULTITHREADED_MAX_WORKERS {
                return E_FAIL;
            }
            st.spawning_workers += 1;
            drop(st);
            let spawned = spawn_mf_worker(self.make_worker_body());
            st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.spawning_workers -= 1;
            st.live_workers += usize::from(spawned);
            self.spawn_cv.notify_all();
            self.notify(true);
            if !spawned { return E_FAIL; }
            if st.closed { return super::MF_E_SHUTDOWN; }
        }
        st.blocked_workers += 1;
        BLOCK_DEPTH.set(1);
        S_OK
    }

    fn enqueue_item_with<F>(self: &Arc<Self>, item: QueuedWorkItem, spawner: F) -> HRESULT
    where
        F: FnOnce(Box<dyn FnOnce() -> u32 + Send>) -> bool,
    {
        enum Action {
            SpawnInitial(QueuedWorkItem),
            Accepted { spawn_extra: bool },
        }

        let action = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.closed {
                    return MF_E_INVALID_WORKQUEUE;
                }
                if st.live_workers == 0 {
                    if st.spawning_workers > 0 {
                        // Never accept work on the assumption that an in-flight initial worker
                        // spawn will succeed; wait until it either comes online, fails, or closes.
                        st = self.spawn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    st.spawning_workers += 1;
                    break Action::SpawnInitial(item);
                }
                // At least one confirmed live worker exists to drain `st.items`.
                // Compensate for long-running callbacks with at most one
                // spare worker. Never relax explicit serial ordering.
                let compensate = st.max_workers > 1 && (st.long_running_workers != 0
                    || crate::misc::rtworkq::long_running(item.queue_id));
                push_by_priority(&mut st.items, item);
                let total_workers = st.live_workers + st.spawning_workers;
                let spawn_extra = st.items.len() > st.idle_workers
                    && total_workers < st.max_workers + usize::from(compensate);
                if spawn_extra {
                    st.spawning_workers += 1;
                }
                self.notify(false);
                break Action::Accepted { spawn_extra };
            }
        };

        match action {
            Action::SpawnInitial(item) => {
                let ok = spawner(self.make_worker_body());
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.spawning_workers = st.spawning_workers.saturating_sub(1);
                if !ok {
                    if st.closed && st.spawning_workers == 0 {
                        self.notify(true);
                    }
                    self.spawn_cv.notify_all();
                    return E_FAIL;
                }
                st.live_workers += 1;
                self.spawn_cv.notify_all();
                if st.closed {
                    if st.spawning_workers == 0 {
                        self.notify(true);
                    }
                    return MF_E_INVALID_WORKQUEUE;
                }
                push_by_priority(&mut st.items, item);
                self.notify(false);
                S_OK
            }
            Action::Accepted { spawn_extra } => {
                if spawn_extra {
                    let ok = spawner(self.make_worker_body());
                    let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.spawning_workers = st.spawning_workers.saturating_sub(1);
                    if ok {
                        st.live_workers += 1;
                        if !st.items.is_empty() || st.live_workers > st.max_workers {
                            self.notify(false);
                        }
                    }
                    if st.closed && st.spawning_workers == 0 {
                        self.notify(true);
                        self.spawn_cv.notify_all();
                    }
                }
                S_OK
            }
        }
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        self.notify(true);
        self.spawn_cv.notify_all();
    }
}

// MFASYNC_REPLY_CALLBACK changes the result passed to the user's Invoke:
// it receives an acknowledgement token, and returning from Invoke alone
// no longer advances the serial queue. See Wine 12.0-rc2 queue.c,
// serial_queue_submit and serial_queue_is_ack_token, and
// https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mfallocateserialworkqueue
const MFASYNC_REPLY_CALLBACK: u32 = 0x8;
const REPLY_RECEIVED: u32 = 1;
const INVOCATION_RETURNED: u32 = 2;

struct ReplyGate {
    queue_id: u32,
    queue: std::sync::Weak<SerialWorkQueue>,
    state: AtomicU32,
}

impl ReplyGate {
    fn signal(&self, flag: u32) -> HRESULT {
        let Some(queue) = self.queue.upgrade() else {
            return MF_E_INVALID_WORKQUEUE;
        };
        if queue.inner.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return MF_E_INVALID_WORKQUEUE;
        }
        // Inline acknowledgement is as valid as a delayed reply. The
        // second edge advances once, after Invoke has actually returned.
        let old = self.state.fetch_or(flag, Ordering::AcqRel);
        if old & flag != 0 {
            return super::MF_E_INVALIDREQUEST;
        }
        if old != 0 {
            queue.advance_after_completion();
        }
        S_OK
    }
}

struct SerialReply {
    token: ComPtr,
    gate: Arc<ReplyGate>,
}

type ReplyCallback = crate::com::ComObj<Arc<ReplyGate>>;

unsafe fn pinned_reply_gate(pin: &ComPtr) -> Option<Arc<ReplyGate>> {
    let obj = &*pin.as_ptr().cast::<AsyncResultObj>();
    obj.extension.get()?.downcast_ref::<Arc<ReplyGate>>().cloned()
}

unsafe fn reply_gate(result: *mut c_void) -> Option<Arc<ReplyGate>> {
    // Advancing the queue may drop its last reference to the token.
    let pin = pin_native_result(result)?;
    pinned_reply_gate(&pin)
}

unsafe extern "win64" fn reply_qi(
    this: *mut ReplyCallback,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::com::qi_helper(this, iid, out, &[super::IID_IMFAsyncCallback])
}

unsafe extern "win64" fn reply_parameters(
    this: *mut ReplyCallback,
    flags: *mut u32,
    queue: *mut u32,
) -> HRESULT {
    if this.is_null() || flags.is_null() || queue.is_null() {
        return E_POINTER;
    }
    let gate = &(*this).inner;
    flags.write_unaligned(0);
    queue.write_unaligned(gate.queue_id);
    S_OK
}

unsafe extern "win64" fn reply_invoke(this: *mut ReplyCallback, result: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(gate) = reply_gate(result) else {
        return E_INVALIDARG;
    };
    if !Arc::ptr_eq(&gate, &(*this).inner) {
        return E_INVALIDARG;
    }
    gate.signal(REPLY_RECEIVED)
}

impl SerialReply {
    unsafe fn new(queue_id: u32, queue: &Arc<SerialWorkQueue>) -> Result<Self, HRESULT> {
        static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let vtable = VTABLE.get_or_init(|| register_vtable([
            reply_qi as *const () as usize,
            crate::com::com_add_ref::<Arc<ReplyGate>> as *const () as usize,
            crate::com::com_release::<Arc<ReplyGate>> as *const () as usize,
            reply_parameters as *const () as usize,
            reply_invoke as *const () as usize,
        ]));
        let gate = Arc::new(ReplyGate {
            queue_id,
            queue: Arc::downgrade(queue),
            state: AtomicU32::new(0),
        });
        let callback = ReplyCallback::new(vtable.as_ptr(), Arc::clone(&gate));
        let mut token = std::ptr::null_mut();
        let hr = create_async_result(
            std::ptr::null_mut(),
            callback.cast(),
            std::ptr::null_mut(),
            &mut token,
        );
        ReplyCallback::release(callback);
        if hr < 0 {
            return Err(hr);
        }
        let token = ComPtr::from_raw(token).ok_or(E_FAIL)?;
        async_extension(token.as_ptr())
            .ok_or(E_FAIL)?
            .set(Box::new(Arc::clone(&gate)))
            .map_err(|_| E_FAIL)?;
        Ok(Self { token, gate })
    }
}

/// Strictly serialized FIFO work queue delegating execution to a target queue
/// (based on Wine 11.23 `dlls/rtworkq/queue.c` `serial_queue_ops`).
struct SerialWorkQueueInner {
    pending: VecDeque<QueuedWorkItem>,
    // As in Wine's pending head, both the original and receipt live until
    // acknowledgement. The receipt has only a weak link back to this queue.
    awaiting_reply: Option<(ComPtr, ComPtr)>,
    in_flight: bool,
    closed: bool,
}

struct SerialWorkQueue {
    target_queue_id: u32,
    inner: Mutex<SerialWorkQueueInner>,
}

impl SerialWorkQueue {
    fn new(target_queue_id: u32) -> Arc<Self> {
        Arc::new(Self {
            target_queue_id,
            inner: Mutex::new(SerialWorkQueueInner {
                pending: VecDeque::new(),
                awaiting_reply: None,
                in_flight: false,
                closed: false,
            }),
        })
    }

    fn wrap_for_target(self: &Arc<Self>, mut item: QueuedWorkItem) -> QueuedWorkItem {
        // Only the serial queue that issued this receipt awaits a reply.
        // Any further serial queues in the target chain advance normally.
        let gate = item.reply.as_ref()
            .filter(|reply| std::ptr::eq(reply.gate.queue.as_ptr(), Arc::as_ptr(self)))
            .map(|reply| {
                let held = (item.result.clone(), reply.token.clone());
                let prev = {
                    let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.closed {
                        debug_assert!(st.awaiting_reply.is_none());
                        st.awaiting_reply.replace(held)
                    } else {
                        Some(held)
                    }
                };
                drop(prev);
                Arc::clone(&reply.gate)
            });
        let q = Arc::clone(self);
        let prev_done = item.on_done.take();
        item.on_done = Some(Box::new(move || {
            if let Some(f) = prev_done {
                f();
            }
            if let Some(gate) = gate {
                gate.signal(INVOCATION_RETURNED);
            } else {
                q.advance_after_completion();
            }
        }));
        item
    }

    fn enqueue_item(self: &Arc<Self>, item: QueuedWorkItem) -> HRESULT {
        let dispatch_now = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return MF_E_INVALID_WORKQUEUE;
            }
            if st.in_flight {
                st.pending.push_back(item);
                None
            } else {
                st.in_flight = true;
                Some(item)
            }
        };

        if let Some(item) = dispatch_now {
            let hr = match lookup_queue(self.target_queue_id) {
                Some(target) => target.enqueue_item(self.wrap_for_target(item)),
                None => MF_E_INVALID_WORKQUEUE,
            };
            if hr < 0 {
                // Another thread may have pushed into `st.pending` while `in_flight` was true;
                // advance/drain pending items instead of stranding them with `in_flight = false`.
                self.advance_after_completion();
                return hr;
            }
        }
        S_OK
    }

    fn advance_after_completion(self: &Arc<Self>) {
        loop {
            let (next, held) = {
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if st.closed {
                    return;
                }
                let next = st.pending.pop_front();
                st.in_flight = next.is_some();
                (next, st.awaiting_reply.take())
            };
            // Guest Release can post more work and unlock the queue.
            drop(held);
            let Some(item) = next else {
                return;
            };
            let Some(target) = lookup_queue(self.target_queue_id) else {
                continue;
            };
            let wrapped = self.wrap_for_target(item);
            if target.enqueue_item(wrapped) >= 0 {
                return;
            }
        }
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
    }
}

#[derive(Clone)]
enum QueueHandle {
    Pool(Arc<WorkQueue>),
    Serial(Arc<SerialWorkQueue>),
}

impl QueueHandle {
    fn enqueue_item(&self, item: QueuedWorkItem) -> HRESULT {
        match self {
            QueueHandle::Pool(q) => q.enqueue_item(item),
            QueueHandle::Serial(q) => q.enqueue_item(item),
        }
    }

    fn close_and_target(&self) -> Option<u32> {
        match self {
            QueueHandle::Pool(q) => {
                q.close();
                None
            }
            QueueHandle::Serial(q) => {
                q.close();
                Some(q.target_queue_id)
            }
        }
    }
}

struct WorkQueueRegistry {
    standard: HashMap<u32, Arc<WorkQueue>>,
    custom: HashMap<u32, (u32, QueueHandle)>, // id -> (lock_count, queue)
    next_custom_id: u32,
}

impl WorkQueueRegistry {
    fn new() -> Self {
        Self {
            standard: HashMap::new(),
            custom: HashMap::new(),
            // Private/custom work queue IDs sit in the upper 16 bits (MFASYNC_CALLBACK_QUEUE_PRIVATE_MASK).
            next_custom_id: 0x0001_0001,
        }
    }

    fn alloc_id(&mut self) -> u32 {
        loop {
            let id = self.next_custom_id;
            self.next_custom_id = self.next_custom_id.wrapping_add(1).max(0x0001_0001);
            if !self.custom.contains_key(&id) {
                return id;
            }
        }
    }
}

fn work_queues() -> &'static Mutex<WorkQueueRegistry> {
    static REG: OnceLock<Mutex<WorkQueueRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(WorkQueueRegistry::new()))
}

/// System pools belong to the generation being shut down. Private queue
/// IDs, including per-stream serializers, outlive it until their final unlock.
pub(in crate::misc) struct RetiringPools(HashMap<u32, Arc<WorkQueue>>);

pub(in crate::misc) fn retire_system_queues() -> RetiringPools {
    let pools = {
        let mut registry = work_queues().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut registry.standard)
    };
    for pool in pools.values() {
        pool.close();
    }
    RetiringPools(pools)
}

impl RetiringPools {
    pub(in crate::misc) fn finish_shutdown(self) {
        // MFShutdown must not be called from a work-queue thread. Even
        // there, signal shutdown without attempting to join the caller.
        if !WORKER_POOL.get().is_null() {
            return;
        }
        for pool in self.0.into_values() {
            let mut st = pool.inner.lock().unwrap_or_else(|e| e.into_inner());
            while st.live_workers != 0 || st.spawning_workers != 0 || st.finishing_workers != 0 {
                st = pool.spawn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

fn is_standard_queue(dw_queue: u32) -> bool {
    matches!(
        dw_queue,
        MFASYNC_CALLBACK_QUEUE_STANDARD
            | MFASYNC_CALLBACK_QUEUE_RT
            | MFASYNC_CALLBACK_QUEUE_IO
            | MFASYNC_CALLBACK_QUEUE_TIMER
            | MFASYNC_CALLBACK_QUEUE_MULTITHREADED
            | MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION
    )
}

fn standard_queue_concurrency(dw_queue: u32) -> usize {
    match dw_queue {
        MFASYNC_CALLBACK_QUEUE_IO
        | MFASYNC_CALLBACK_QUEUE_MULTITHREADED
        | MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION => MULTITHREADED_MAX_WORKERS,
        _ => 1,
    }
}

fn lookup_queue(dw_queue: u32) -> Option<QueueHandle> {
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    if is_standard_queue(dw_queue) {
        let concurrency = standard_queue_concurrency(dw_queue);
        return Some(QueueHandle::Pool(Arc::clone(
            reg.standard
                .entry(dw_queue)
                .or_insert_with(|| WorkQueue::new(concurrency)),
        )));
    }
    reg.custom.get(&dw_queue).map(|(_, q)| q.clone())
}

fn current_pool(id: u32) -> Option<Arc<WorkQueue>> {
    let current = WORKER_POOL.get();
    if current.is_null() || id == MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION {
        return None;
    }
    let reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let pool = match reg.standard.get(&id) {
        Some(q) => q,
        None => match reg.custom.get(&id)? {
            (_, QueueHandle::Pool(q)) => q,
            _ => return None,
        },
    };
    (Arc::as_ptr(pool) == current).then(|| Arc::clone(pool))
}

// Win7 SP1 x64 MFPlat: IsQueueThread 0x288fc, BlockThread 0x31eec,
// UnblockThread 0x31198. Only the standard pool gains a spare worker.
pub unsafe extern "win64" fn MFIsQueueThread(id: u32) -> i32 {
    i32::from(current_pool(id).is_some())
}

pub unsafe extern "win64" fn MFBlockThread() -> HRESULT {
    current_pool(MFASYNC_CALLBACK_QUEUE_STANDARD).map_or(S_OK, |pool| pool.block())
}

pub unsafe extern "win64" fn MFUnblockThread() -> HRESULT {
    if let Some(pool) = current_pool(MFASYNC_CALLBACK_QUEUE_STANDARD) {
        match BLOCK_DEPTH.get() {
            0 => {}
            1 => pool.finish_block(),
            depth => BLOCK_DEPTH.set(depth - 1),
        }
    }
    S_OK
}

pub(in crate::misc) unsafe fn allocate_work_queue(
    kind: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    use crate::misc::rtworkq::{RTWQ_MULTITHREADED_WORKQUEUE, RTWQ_STANDARD_WORKQUEUE, RTWQ_WINDOW_WORKQUEUE};
    let queue = match kind {
        RTWQ_STANDARD_WORKQUEUE => WorkQueue::new(1),
        RTWQ_WINDOW_WORKQUEUE => match WindowWake::create() {
            Ok(window) => WorkQueue::create(1, Some(window)),
            Err(hr) => return hr,
        },
        RTWQ_MULTITHREADED_WORKQUEUE => WorkQueue::new(MULTITHREADED_MAX_WORKERS),
        _ => return E_INVALIDARG,
    };
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let id = reg.alloc_id();
    reg.custom.insert(id, (1, QueueHandle::Pool(queue)));
    std::ptr::write_unaligned(pdw_work_queue, id);
    S_OK
}

/// A byte stream has one cursor. Serialize its transfers while allowing
/// independent streams to run concurrently on the system I/O pool. Acquire
/// no queue resources for streams which only use synchronous operations.
#[derive(Default)]
pub(super) struct SerialIoQueue(AtomicU32);

impl SerialIoQueue {
    pub(super) fn id(&self) -> Result<u32, HRESULT> {
        let id = self.0.load(Ordering::Acquire);
        if id != 0 {
            return Ok(id);
        }
        let mut fresh = 0;
        let hr = unsafe { allocate_serial_work_queue(MFASYNC_CALLBACK_QUEUE_IO, &mut fresh) };
        if hr < 0 {
            return Err(hr);
        }
        match self.0.compare_exchange(0, fresh, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(fresh),
            Err(existing) => {
                unsafe { crate::misc::rtworkq::RtwqUnlockWorkQueue(fresh) };
                Ok(existing)
            }
        }
    }
}

impl Drop for SerialIoQueue {
    fn drop(&mut self) {
        let id = *self.0.get_mut();
        if id != 0 {
            unsafe { crate::misc::rtworkq::RtwqUnlockWorkQueue(id) };
        }
    }
}

pub(super) unsafe fn allocate_serial_work_queue(
    dw_target_queue: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    crate::misc::rtworkq::allocate_serial_queue(dw_target_queue, pdw_work_queue)
}

pub(in crate::misc) unsafe fn allocate_serial_target(
    dw_target_queue: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_work_queue, 0);
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    if is_standard_queue(dw_target_queue) {
        let concurrency = standard_queue_concurrency(dw_target_queue);
        reg.standard
            .entry(dw_target_queue)
            .or_insert_with(|| WorkQueue::new(concurrency));
    } else if let Some((refs, _)) = reg.custom.get_mut(&dw_target_queue) {
        *refs = refs.saturating_add(1);
    } else {
        return MF_E_INVALID_WORKQUEUE;
    }
    let id = reg.alloc_id();
    reg.custom.insert(
        id,
        (1, QueueHandle::Serial(SerialWorkQueue::new(dw_target_queue))),
    );
    std::ptr::write_unaligned(pdw_work_queue, id);
    S_OK
}

pub(in crate::misc) fn lock_work_queue(dw_work_queue: u32) -> HRESULT {
    if is_standard_queue(dw_work_queue) {
        return S_OK;
    }
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = reg.custom.get_mut(&dw_work_queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    *refs = refs.saturating_add(1);
    S_OK
}

// Defer destruction of queued COM objects until RTWQ's metadata lock has
// been released. This includes closing a serial queue still awaiting reply.
pub(in crate::misc) struct QueueCleanup(Vec<QueueHandle>);

pub(in crate::misc) fn unlock_work_queue(dw_work_queue: u32) -> (HRESULT, QueueCleanup) {
    let mut cleanup = QueueCleanup(Vec::new());
    let hr = release_queue_chain(dw_work_queue, &mut cleanup);
    (hr, cleanup)
}

fn release_queue_chain(mut dw_work_queue: u32, cleanup: &mut QueueCleanup) -> HRESULT {
    let mut first = true;
    loop {
        if is_standard_queue(dw_work_queue) {
            return S_OK;
        }
        let to_close = {
            let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
            let Some((refs, _)) = reg.custom.get_mut(&dw_work_queue) else {
                return if first { MF_E_INVALID_WORKQUEUE } else { S_OK };
            };
            if *refs > 1 {
                *refs -= 1;
                None
            } else {
                reg.custom.remove(&dw_work_queue).map(|(_, q)| q)
            }
        };
        first = false;
        let Some(q) = to_close else {
            return S_OK;
        };
        let target = q.close_and_target();
        cleanup.0.push(q);
        match target {
            Some(target_id) => dw_work_queue = target_id,
            None => return S_OK,
        }
    }
}

/// Query `IMFAsyncCallback::GetParameters` (slot 3) to honor a callback's preferred work queue,
/// falling back to `MFASYNC_CALLBACK_QUEUE_STANDARD` if `E_NOTIMPL` or unset.
pub(super) unsafe fn callback_preferred_queue(p_callback: *mut c_void) -> u32 {
    if p_callback.is_null() || is_live_native_result(p_callback) {
        return MFASYNC_CALLBACK_QUEUE_STANDARD;
    }
    let Ok(watch) = MethodWatch::capture(p_callback, [3]) else {
        return MFASYNC_CALLBACK_QUEUE_STANDARD;
    };
    let Ok(get) = watch.target(3) else {
        return MFASYNC_CALLBACK_QUEUE_STANDARD;
    };
    if get == async_res_get_state as *const () as usize || is_live_native_result(p_callback) {
        return MFASYNC_CALLBACK_QUEUE_STANDARD;
    }
    let mut flags = 0u32;
    let mut queue = 0u32;
    let hr = crate::call_guest8(
        get,
        p_callback as u64,
        &mut flags as *mut u32 as u64,
        &mut queue as *mut u32 as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0
        && watch.target(3).is_ok()
        && (is_standard_queue(queue) || lookup_queue(queue).is_some())
    {
        queue
    } else {
        MFASYNC_CALLBACK_QUEUE_STANDARD
    }
}

pub(super) unsafe fn put_work_item_ex2(
    dw_queue: u32,
    l_priority: i32,
    p_result: *mut c_void,
) -> HRESULT {
    let generation = crate::misc::rtworkq::active_generation();
    put_result_at_generation(dw_queue, l_priority, p_result, generation)
}

pub(in crate::misc) unsafe fn put_result_at_generation(
    queue: u32,
    priority: i32,
    result: *mut c_void,
    generation: Option<u64>,
) -> HRESULT {
    let queue = crate::misc::rtworkq::normalize_queue_id(queue);
    enqueue_result(queue, priority, result, None, None, generation)
}

// The result must be one of our AsyncResultObj instances. The setup and
// completion hooks run on the target queue with no queue mutex held.
pub(in crate::misc) unsafe fn queue_control_item(
    queue: u32,
    result: *mut c_void,
    on_start: Box<dyn FnOnce() -> HRESULT + Send>,
    on_done: Box<dyn FnOnce() + Send>,
) -> HRESULT {
    enqueue_result(queue, 0, result, Some(on_start), Some(on_done), None)
}

unsafe fn enqueue_result(
    dw_queue: u32,
    l_priority: i32,
    p_result: *mut c_void,
    on_start: Option<Box<dyn FnOnce() -> HRESULT + Send>>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
    generation: Option<u64>,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(q) = lookup_queue(dw_queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    let (result, target) = match acquire_result_and_target(p_result, true, true) {
        Ok(AcquiredResult::Reply(gate)) => {
            return if gate.queue_id == dw_queue {
                gate.signal(REPLY_RECEIVED)
            } else {
                E_INVALIDARG
            };
        }
        Ok(AcquiredResult::Ready { result: Some(result), target }) => (result, target),
        Ok(AcquiredResult::Ready { result: None, .. }) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    enqueue_acquired_on_queue(q, dw_queue, l_priority, result, target, on_start, on_done, generation)
}

unsafe fn enqueue_acquired_on_queue(
    q: QueueHandle,
    dw_queue: u32,
    l_priority: i32,
    result: ComPtr,
    target: AsyncTarget,
    on_start: Option<Box<dyn FnOnce() -> HRESULT + Send>>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
    generation: Option<u64>,
) -> HRESULT {
    let mut reply = None;
    if let (QueueHandle::Serial(serial), Some(callback), None) = (&q, target.callback.as_ref(), &on_start) {
        let mut flags = 0u32;
        let mut queue = 0u32;
        let hr = match callback.get_parameters(&mut flags, &mut queue) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr >= 0 && flags & MFASYNC_REPLY_CALLBACK != 0 {
            match SerialReply::new(dw_queue, serial) {
                Ok(receipt) => reply = Some(receipt),
                Err(hr) => return hr,
            }
        }
    }
    if let Some(callback) = target.callback.as_ref() {
        if let Err(hr) = callback.validate() {
            return hr;
        }
    }
    // A callback can re-enter startup and shutdown from GetParameters
    // or AddRef. Do not send old work into the new generation.
    if generation.is_some() && generation != crate::misc::rtworkq::active_generation() {
        return super::MF_E_SHUTDOWN;
    }
    q.enqueue_item(QueuedWorkItem {
        queue_id: dw_queue,
        result,
        target: Some(target),
        reply,
        submitted: Instant::now(),
        priority: l_priority,
        on_start,
        on_done,
    })
}

pub(super) unsafe fn put_work_item_ex(dw_queue: u32, p_result: *mut c_void) -> HRESULT {
    put_work_item_ex2(dw_queue, 0, p_result)
}

pub(super) unsafe fn put_work_item2(
    dw_queue: u32,
    l_priority: i32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    let generation = crate::misc::rtworkq::active_generation();
    let dw_queue = crate::misc::rtworkq::normalize_queue_id(dw_queue);
    if lookup_queue(dw_queue).is_none() {
        return MF_E_INVALID_WORKQUEUE;
    }
    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, p_state, &mut async_res);
    if hr < 0 {
        return hr;
    }
    let hr = enqueue_result(dw_queue, l_priority, async_res, None, None, generation);
    com_call_release(async_res);
    hr
}

pub(super) unsafe fn put_work_item(
    dw_queue: u32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    put_work_item2(dw_queue, 0, p_callback, p_state)
}

// ============================================================================
// Scheduled Timer Work Items (MFScheduleWorkItem[Ex] / MFCancelWorkItem)
// ============================================================================

const SCHEDULED_ITEM_KEY_TAG: u64 = 0x2000_0000_0000_0000;
static NEXT_TIMER_KEY_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScheduledEntry {
    key: u64,
    start: Instant,
    delay: Duration,
    result: ComPtr,
}

#[derive(Default)]
struct TimerSchedulerState {
    entries: Vec<ScheduledEntry>,
    closed: bool,
    thread_started: bool,
    thread_starting: bool,
    worker: Option<std::thread::ThreadId>,
}

// Owned by one startup generation. Once closed, a caller still holding an
// Arc (for example after a reentrant AddRef) cannot submit to a new session.
#[derive(Default)]
pub(in crate::misc) struct TimerScheduler {
    generation: u64,
    state: Mutex<TimerSchedulerState>,
    cv: Condvar,
}

impl TimerScheduler {
    pub(in crate::misc) fn new(generation: u64) -> Self {
        Self { generation, ..Self::default() }
    }

    // Called under the RTWQ lifecycle mutex. Never release COM here.
    pub(in crate::misc) fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.cv.notify_all();
    }

    pub(in crate::misc) fn finish_shutdown(&self) {
        let pending = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.entries)
        };
        drop(pending);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let caller = std::thread::current().id();
        while (st.thread_starting || st.thread_started) && st.worker != Some(caller) {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn next(&self) -> Option<ComPtr> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.closed {
                return None;
            }
            let now = Instant::now();
            let next = st.entries.iter().enumerate().map(|(index, entry)| {
                let elapsed = now.saturating_duration_since(entry.start);
                (entry.delay.saturating_sub(elapsed), entry.key, index)
            }).min();
            if let Some((wait, _, index)) = next {
                if wait.is_zero() {
                    return Some(st.entries.swap_remove(index).result);
                }
                // Only bound the host wait interval. Even i64::MIN remains
                // cancellable without truncating the requested delay.
                let slice = wait.min(Duration::from_secs(24 * 3600));
                st = self.cv.wait_timeout(st, slice).unwrap_or_else(|e| e.into_inner()).0;
            } else {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn start(self: &Arc<Self>) -> Result<(), HRESULT> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while st.thread_starting && !st.closed {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.closed {
                return Err(super::MF_E_SHUTDOWN);
            }
            if st.thread_started {
                return Ok(());
            }
            st.thread_starting = true;
            st.thread_started = true;
        }
        let timer = Arc::clone(self);
        let ok = spawn_mf_worker(Box::new(move || {
            timer.state.lock().unwrap_or_else(|e| e.into_inner()).worker =
                Some(std::thread::current().id());
            let apartment = WorkerApartment::enter();
            while let Some(result) = timer.next() {
                unsafe { invoke_at_priority(result.as_ptr(), 0, Some(timer.generation)) };
            }
            drop(apartment);
            let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
            st.worker = None;
            st.thread_started = false;
            timer.cv.notify_all();
            0
        }));
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // A fast worker may already have observed shutdown and exited.
        if !ok {
            st.thread_started = false;
        }
        st.thread_starting = false;
        self.cv.notify_all();
        if st.closed {
            Err(super::MF_E_SHUTDOWN)
        } else if !ok {
            Err(E_FAIL)
        } else {
            Ok(())
        }
    }
}

pub(super) unsafe fn schedule_work_item_ex(
    p_result: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(timer) = crate::misc::rtworkq::active_timer(true) else {
        return super::MF_E_SHUTDOWN;
    };
    schedule_on_timer(timer, p_result, timeout_ms, p_key)
}

unsafe fn schedule_on_timer(
    timer: Arc<TimerScheduler>,
    p_result: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    let (result, target) = match acquire_result_and_target(p_result, true, false) {
        Ok(AcquiredResult::Ready { result: Some(result), target }) => (result, target),
        Ok(AcquiredResult::Ready { result: None, .. } | AcquiredResult::Reply(_)) => {
            return E_INVALIDARG;
        }
        Err(hr) => return hr,
    };
    // Release the temporary target pin outside any lock while `result` stays pinned.
    drop(target);
    if let Err(hr) = timer.start() {
        return hr;
    }

    // Wine 12.0-rc2 queue_submit_timer passes milliseconds scaled to
    // FILETIME ticks. Negative intervals are relative, while positive
    // intervals refer to the Windows epoch. Avoid a signed multiplication.
    let start = Instant::now();
    let delay = if timeout_ms <= 0 {
        Duration::from_millis(timeout_ms.unsigned_abs())
    } else {
        let now = crate::types::now_filetime();
        let elapsed = Duration::new(now / 10_000_000, (now % 10_000_000) as u32 * 100);
        Duration::from_millis(timeout_ms as u64).saturating_sub(elapsed)
    };
    let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed || !crate::misc::rtworkq::is_platform_active() {
        drop(st);
        return super::MF_E_SHUTDOWN;
    }
    let key = loop {
        let seq = NEXT_TIMER_KEY_SEQ.fetch_add(1, Ordering::Relaxed) & 0x0FFF_FFFF_FFFF_FFFF;
        let candidate = SCHEDULED_ITEM_KEY_TAG | seq;
        if seq != 0 && !st.entries.iter().any(|entry| entry.key == candidate) {
            break candidate;
        }
    };
    if st.entries.try_reserve(1).is_err() {
        drop(st);
        return crate::types::E_OUTOFMEMORY;
    }
    st.entries.push(ScheduledEntry { key, start, delay, result });
    // Publish before waking the worker, even for an immediate timeout.
    if !p_key.is_null() {
        p_key.write_unaligned(key);
    }
    timer.cv.notify_all();
    S_OK
}

pub(super) unsafe fn schedule_work_item(
    p_callback: *mut c_void,
    p_state: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(timer) = crate::misc::rtworkq::active_timer(true) else {
        return super::MF_E_SHUTDOWN;
    };
    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, p_state, &mut async_res);
    if hr < 0 {
        return hr;
    }
    let hr = schedule_on_timer(timer, async_res, timeout_ms, p_key);
    com_call_release(async_res);
    hr
}

pub(in crate::misc) unsafe fn cancel_work_item(key: u64) -> HRESULT {
    let Some(timer) = crate::misc::rtworkq::active_timer(false) else {
        return MF_E_NOT_FOUND;
    };
    let removed = {
        let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.entries.iter().position(|e| e.key == key) {
            timer.cv.notify_all();
            Some(st.entries.swap_remove(pos).result)
        } else {
            None
        }
    };
    if let Some(ar) = removed {
        drop(ar);
        S_OK
    } else {
        MF_E_NOT_FOUND
    }
}

pub(super) unsafe fn get_timer_periodicity(pdw_periodicity: *mut u32) -> HRESULT {
    if pdw_periodicity.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_periodicity, 10);
    S_OK
}

#[cfg(test)]
pub(super) fn test_concurrent_initial_spawn_failure(
    cb1: usize,
    cb2: usize,
    t2_succeeds: bool,
) -> (HRESULT, HRESULT, usize) {
    let q = WorkQueue::new(1);
    let q1 = Arc::clone(&q);
    let q2 = Arc::clone(&q);
    let entered_spawn = Arc::new((Mutex::new(false), Condvar::new()));
    let release_spawn = Arc::new((Mutex::new(false), Condvar::new()));
    let entered1 = Arc::clone(&entered_spawn);
    let release1 = Arc::clone(&release_spawn);

    let t1 = std::thread::spawn(move || {
        let mut ar: *mut c_void = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                create_async_result(
                    std::ptr::null_mut(),
                    cb1 as *mut c_void,
                    std::ptr::null_mut(),
                    &mut ar,
                ),
                S_OK
            );
        }
        let hr = q1.enqueue_item_with(
            QueuedWorkItem {
                queue_id: MFASYNC_CALLBACK_QUEUE_STANDARD,
                result: unsafe { ComPtr::from_raw(ar).unwrap() },
                target: None,
                reply: None,
                submitted: Instant::now(),
                priority: 0,
                on_start: None,
                on_done: None,
            },
            |_body| {
            {
                let (m, cv) = &*entered1;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
            {
                let (m, cv) = &*release1;
                let mut g = m.lock().unwrap();
                while !*g {
                    g = cv.wait(g).unwrap();
                }
            }
            false
        });
        hr
    });

    // Wait until t1 is inside its initial worker spawn attempt.
    {
        let (m, cv) = &*entered_spawn;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait(g).unwrap();
        }
    }

    // Start t2 concurrently while t1's initial spawn is still in flight.
    let t2 = std::thread::spawn(move || {
        let mut ar: *mut c_void = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                create_async_result(
                    std::ptr::null_mut(),
                    cb2 as *mut c_void,
                    std::ptr::null_mut(),
                    &mut ar,
                ),
                S_OK
            );
        }
        let hr = q2.enqueue_item_with(
            QueuedWorkItem {
                queue_id: MFASYNC_CALLBACK_QUEUE_STANDARD,
                result: unsafe { ComPtr::from_raw(ar).unwrap() },
                target: None,
                reply: None,
                submitted: Instant::now(),
                priority: 0,
                on_start: None,
                on_done: None,
            },
            move |body| {
            if t2_succeeds {
                spawn_mf_worker(body)
            } else {
                false
            }
        });
        hr
    });

    // Give t2 time to enter `enqueue_with` and block on `spawn_cv` before failing t1's spawn.
    std::thread::sleep(std::time::Duration::from_millis(20));
    {
        let (m, cv) = &*release_spawn;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    let hr1 = t1.join().unwrap();
    let hr2 = t2.join().unwrap();
    let queued_after = q.inner.lock().unwrap().items.len();
    q.close();
    (hr1, hr2, queued_after)
}

#[test]
fn event_only_completion_rejects_wait_only_handle() {
    use crate::kernel32::threads::{CreateEventExW, WaitForSingleObject};
    use std::ptr::null_mut;
    unsafe {
        let event = CreateEventExW(null_mut(), std::ptr::null(), 0, crate::handles::EVENT_SYNCHRONIZE);
        assert!(!event.is_null());
        let mut result = null_mut();
        assert_eq!(create_async_result(null_mut(), null_mut(), null_mut(), &mut result), S_OK);
        (*result.cast::<AsyncResultObj>()).pub_hdr.h_event.store(event as usize, Ordering::Release);
        assert_eq!(invoke_callback(result), 0x8007_0005u32 as HRESULT);
        assert_eq!(WaitForSingleObject(event, 0), 258);
        assert_eq!(com_call_release(result), 0);
        assert!(crate::handles::event_grant(event).is_none());
    }
}

#[test]
fn stream_queue_lives_across_startup_and_can_be_released_by_its_worker() {
    use crate::misc::{mfplat, rtworkq};
    unsafe {
        let null = std::ptr::null_mut();
        assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
        let owner = SerialIoQueue::default();
        assert_eq!(owner.0.load(Ordering::Acquire), 0);
        let id = std::thread::scope(|scope| {
            let other = scope.spawn(|| owner.id().unwrap());
            let id = owner.id().unwrap();
            assert_eq!(other.join().unwrap(), id);
            id
        });
        assert_eq!(mfplat::MFShutdown(), S_OK);
        assert_eq!(rtworkq::RtwqStartup(), S_OK);
        assert_eq!(owner.id().unwrap(), id);
        assert_eq!(rtworkq::RtwqLockWorkQueue(id), S_OK);
        assert_eq!(rtworkq::RtwqUnlockWorkQueue(id), S_OK);

        let mut result = null;
        assert_eq!(create_async_result(null, null, null, &mut result), S_OK);
        let event = crate::kernel32::threads::CreateEventW(null, 0, 0, std::ptr::null());
        assert!(!event.is_null());
        (*result.cast::<AsyncResultObj>()).pub_hdr.h_event.store(event as usize, Ordering::Release);
        assert!(async_extension(result).unwrap().set(Box::new(owner)).is_ok());
        // Force the work item to hold the final result reference, as
        // when a caller releases a byte stream after beginning a read.
        let (start, wait) = std::sync::mpsc::channel();
        let (done, completed) = std::sync::mpsc::channel();
        let limit = Duration::from_secs(3);
        assert_eq!(
            queue_control_item(
                id,
                result,
                Box::new(move || wait.recv_timeout(limit).map_or(E_FAIL, |()| S_OK)),
                Box::new(move || {
                    let _ = done.send(rtworkq::RtwqLockWorkQueue(id));
                }),
            ),
            S_OK
        );
        assert_eq!(com_call_release(result), 1);
        start.send(()).unwrap();
        assert_eq!(completed.recv_timeout(limit).unwrap(), MF_E_INVALID_WORKQUEUE);
        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
    }
}

#[test]
fn forged_and_invalid_results_are_rejected_without_retaining() {
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::misc::rtworkq;
    use std::ptr::null_mut;

    #[allow(dead_code)]
    #[repr(C)]
    struct ForeignEventResult {
        hdr: MfAsyncResultHeader,
        refs: AtomicU32,
    }

    unsafe extern "win64" fn foreign_qi(
        _this: usize,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            std::ptr::write_unaligned(out, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn foreign_add_ref(this: usize) -> u32 {
        (&*(this as *const ForeignEventResult)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn foreign_release(this: usize) -> u32 {
        let prev = (&*(this as *const ForeignEventResult)).refs.fetch_sub(1, Ordering::AcqRel);
        prev.saturating_sub(1)
    }

    unsafe {
        let event = CreateEventW(null_mut(), 1, 0, std::ptr::null());
        assert!(!event.is_null());

        // Keep the shorter forged header separate from stack outputs. A
        // native result's private tail would otherwise overlap those slots.
        let mut forged = Box::new(MfAsyncResultHeader {
            vtbl: async_result_vtable().as_ptr(),
            overlapped: std::cell::UnsafeCell::new([0u8; 32]),
            p_callback: 0,
            hr_status_result: AtomicI32::new(S_OK),
            dw_bytes_transferred: AtomicU32::new(0),
            h_event: AtomicUsize::new(event as usize),
        });
        let forged_ptr = std::ptr::addr_of_mut!(*forged).cast::<c_void>();
        let mut out = null_mut();
        assert!(!is_live_native_result(forged_ptr));
        assert!(pin_native_result(forged_ptr).is_none());
        assert!(reply_gate(forged_ptr).is_none());
        assert_eq!(async_res_qi(forged_ptr as usize, &IID_IUnknown, &mut out), E_INVALIDARG);
        assert_eq!(async_res_add_ref(forged_ptr as usize), 0);
        assert_eq!(async_res_release(forged_ptr as usize), 0);
        assert_eq!(async_res_get_state(forged_ptr as usize, &mut out), E_INVALIDARG);
        assert_eq!(async_res_get_status(forged_ptr as usize), E_INVALIDARG);
        assert_eq!(async_res_set_status(forged_ptr as usize, S_OK), E_INVALIDARG);
        assert_eq!(async_res_get_object(forged_ptr as usize, &mut out), E_INVALIDARG);
        assert!(async_res_get_state_no_add_ref(forged_ptr as usize).is_null());
        assert_eq!(extract_async_target(forged_ptr).err(), Some(E_INVALIDARG));
        assert_eq!(validate_target(forged_ptr), Err(E_INVALIDARG));

        assert_eq!(rtworkq::RtwqStartup(), S_OK);
        let mut key = 0u64;
        assert_eq!(invoke_callback(forged_ptr), E_INVALIDARG);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, forged_ptr), E_INVALIDARG);
        assert_eq!(schedule_work_item_ex(forged_ptr, -10, &mut key), E_INVALIDARG);
        assert_eq!(key, 0);
        assert_eq!(WaitForSingleObject(event, 0), 258);

        let invalid = 0x1234usize as *mut c_void;
        assert_eq!(extract_async_target(invalid).err(), Some(E_INVALIDARG));
        assert_eq!(validate_target(invalid), Err(E_INVALIDARG));
        assert_eq!(invoke_callback(invalid), E_INVALIDARG);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, invalid), E_INVALIDARG);
        assert_eq!(schedule_work_item_ex(invalid, -10, &mut key), E_INVALIDARG);

        forged.vtbl = 0xdead_beefusize as *const usize;
        let forged_ptr = std::ptr::addr_of_mut!(*forged).cast::<c_void>();
        assert_eq!(extract_async_target(forged_ptr).err(), Some(E_INVALIDARG));
        assert_eq!(validate_target(forged_ptr), Err(E_INVALIDARG));
        assert_eq!(invoke_callback(forged_ptr), E_INVALIDARG);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, forged_ptr), E_INVALIDARG);
        assert_eq!(schedule_work_item_ex(forged_ptr, -10, &mut key), E_INVALIDARG);
        assert_eq!(WaitForSingleObject(event, 0), 258);

        static FOREIGN_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let foreign_vtbl = FOREIGN_VTBL.get_or_init(|| {
            register_vtable([
                foreign_qi as *const () as usize,
                foreign_add_ref as *const () as usize,
                foreign_release as *const () as usize,
            ])
        });
        let mut foreign = ForeignEventResult {
            hdr: MfAsyncResultHeader {
                vtbl: foreign_vtbl.as_ptr(),
                overlapped: std::cell::UnsafeCell::new([0u8; 32]),
                p_callback: 0x1234,
                hr_status_result: AtomicI32::new(S_OK),
                dw_bytes_transferred: AtomicU32::new(0),
                h_event: AtomicUsize::new(event as usize),
            },
            refs: AtomicU32::new(1),
        };
        let foreign_ptr = (&mut foreign as *mut ForeignEventResult).cast::<c_void>();
        assert_eq!(invoke_callback(foreign_ptr), E_INVALIDARG);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, foreign_ptr), E_INVALIDARG);
        assert_eq!(foreign.refs.load(Ordering::Acquire), 1);

        foreign.hdr.p_callback = 0;
        assert_eq!(invoke_callback(foreign_ptr), S_OK);
        assert_eq!(WaitForSingleObject(event, 0), 0);
        assert_eq!(ResetEvent(event), 1);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, foreign_ptr), S_OK);
        assert_eq!(WaitForSingleObject(event, 3000), 0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while foreign.refs.load(Ordering::Acquire) != 1 {
            assert!(Instant::now() < deadline, "foreign event-only result leaked reference");
            std::thread::sleep(Duration::from_millis(2));
        }

        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
        assert_eq!(CloseHandle(event), 1);
    }
}

#[test]
fn reentrant_release_during_callbacks_keeps_native_result_alive() {
    use crate::misc::rtworkq;
    use std::ptr::null_mut;

    #[allow(dead_code)]
    #[repr(C)]
    struct ReentrantCallback {
        vtbl: *const usize,
        refs: AtomicU32,
        release_on_addref: AtomicUsize,
        release_on_params: AtomicUsize,
        invoked: AtomicU32,
        done_mu: Mutex<bool>,
        done_cv: Condvar,
    }

    unsafe extern "win64" fn cb_qi(
        _this: usize,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            std::ptr::write_unaligned(out, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn cb_add_ref(this: usize) -> u32 {
        let cb = &*(this as *const ReentrantCallback);
        let refs = cb.refs.fetch_add(1, Ordering::AcqRel) + 1;
        let target = cb.release_on_addref.swap(0, Ordering::AcqRel);
        if target != 0 {
            com_call_release(target as *mut c_void);
        }
        refs
    }

    unsafe extern "win64" fn cb_release(this: usize) -> u32 {
        let cb = &*(this as *const ReentrantCallback);
        let prev = cb.refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut ReentrantCallback));
            0
        } else {
            prev.saturating_sub(1)
        }
    }

    unsafe extern "win64" fn cb_get_params(
        this: usize,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        let cb = &*(this as *const ReentrantCallback);
        let target = cb.release_on_params.swap(0, Ordering::AcqRel);
        if target != 0 {
            com_call_release(target as *mut c_void);
        }
        if !flags.is_null() {
            flags.write_unaligned(0);
        }
        if !queue.is_null() {
            queue.write_unaligned(MFASYNC_CALLBACK_QUEUE_STANDARD);
        }
        S_OK
    }

    unsafe extern "win64" fn cb_invoke(this: usize, result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const ReentrantCallback);
        if async_res_get_status(result as usize) == S_OK {
            cb.invoked.fetch_add(1, Ordering::AcqRel);
        }
        let mut done = cb.done_mu.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cb.done_cv.notify_all();
        S_OK
    }

    unsafe fn wait_done(cb: *const ReentrantCallback) {
        let cb = &*cb;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut done = cb.done_mu.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for reentrant callback invocation");
            done = cb.done_cv.wait_timeout(done, rem).unwrap_or_else(|e| e.into_inner()).0;
        }
        *done = false;
    }

    unsafe {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = VTBL.get_or_init(|| {
            register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                cb_release as *const () as usize,
                cb_get_params as *const () as usize,
                cb_invoke as *const () as usize,
            ])
        });
        let cb = Box::into_raw(Box::new(ReentrantCallback {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            release_on_addref: AtomicUsize::new(0),
            release_on_params: AtomicUsize::new(0),
            invoked: AtomicU32::new(0),
            done_mu: Mutex::new(false),
            done_cv: Condvar::new(),
        }));

        for slot in [3usize, 6usize] {
            let mut result = null_mut();
            assert_eq!(create_async_result(cb.cast(), null_mut(), cb.cast(), &mut result), S_OK);
            (*cb).release_on_addref.store(result as usize, Ordering::Release);
            let mut out = null_mut();
            assert_eq!(crate::com::com_call_slot(result, slot, (&mut out as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(out, cb.cast());
            assert!(!is_live_native_result(result));
            com_call_release(out);
        }

        assert_eq!(rtworkq::RtwqStartup(), S_OK);

        let mut res_invoke = null_mut();
        assert_eq!(create_async_result(null_mut(), cb.cast(), null_mut(), &mut res_invoke), S_OK);
        (*cb).release_on_params.store(res_invoke as usize, Ordering::Release);
        assert_eq!(invoke_callback(res_invoke), S_OK);
        wait_done(cb);

        let mut res_enqueue = null_mut();
        assert_eq!(create_async_result(null_mut(), cb.cast(), null_mut(), &mut res_enqueue), S_OK);
        (*cb).release_on_addref.store(res_enqueue as usize, Ordering::Release);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, res_enqueue), S_OK);
        wait_done(cb);

        let mut res_timer = null_mut();
        assert_eq!(create_async_result(null_mut(), cb.cast(), null_mut(), &mut res_timer), S_OK);
        (*cb).release_on_addref.store(res_timer as usize, Ordering::Release);
        let mut key = 0u64;
        assert_eq!(schedule_work_item_ex(res_timer, -1, &mut key), S_OK);
        assert_ne!(key, 0);
        wait_done(cb);

        assert_eq!((*cb).invoked.load(Ordering::Acquire), 3);
        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
        assert_eq!((*cb).refs.load(Ordering::Acquire), 1);
        assert_eq!(com_call_release(cb.cast()), 0);
    }
}

#[test]
fn concurrent_final_release_races_safely_with_result_methods() {
    use std::ptr::null_mut;
    use std::sync::Barrier;

    for iter in 0..128usize {
        unsafe {
            let mut result = null_mut();
            assert_eq!(create_async_result(null_mut(), null_mut(), null_mut(), &mut result), S_OK);
            let raw = result as usize;
            let barrier = Arc::new(Barrier::new(2));
            let b1 = Arc::clone(&barrier);
            let b2 = Arc::clone(&barrier);

            let releaser = std::thread::spawn(move || {
                b1.wait();
                com_call_release(raw as *mut c_void)
            });
            let reader = std::thread::spawn(move || {
                b2.wait();
                match iter % 5 {
                    0 => {
                        let hr = async_res_get_status(raw);
                        assert!(hr == S_OK || hr == E_INVALIDARG);
                    }
                    1 => {
                        let hr = async_res_set_status(raw, S_OK);
                        assert!(hr == S_OK || hr == E_INVALIDARG);
                    }
                    2 => {
                        let mut out = null_mut();
                        let hr = async_res_qi(raw, &IID_IUnknown, &mut out);
                        assert!(hr == S_OK || hr == E_INVALIDARG);
                        if hr == S_OK {
                            assert_eq!(out, raw as *mut c_void);
                            com_call_release(out);
                        }
                    }
                    3 => {
                        assert!(reply_gate(raw as *mut c_void).is_none());
                    }
                    _ => {
                        assert!(async_res_get_state_no_add_ref(raw).is_null());
                    }
                }
            });

            let _ = releaser.join().unwrap();
            reader.join().unwrap();
            assert!(!is_live_native_result(raw as *mut c_void));
        }
    }
}

#[test]
fn callback_watch_rejects_replacement_and_revocation_across_retain_reacquire_and_dispatch() {
    use crate::misc::rtworkq;
    use std::ptr::null_mut;

    #[repr(C)]
    struct WatchedCb {
        vtbl: AtomicUsize,
        refs: AtomicU32,
        add_refs: AtomicU32,
        releases: AtomicU32,
        get_params_calls: AtomicU32,
        invokes: AtomicU32,
        stale_releases: AtomicU32,
        stale_invokes: AtomicU32,
        swap_vtbl_on_addref: AtomicUsize,
        tamper_slot_on_addref: AtomicUsize,
        tamper_slot_on_params: AtomicUsize,
        params_flags: AtomicU32,
        params_queue: AtomicU32,
        tamper_target: usize,
        mutable_vtbl: *const [AtomicUsize; 5],
    }

    unsafe extern "win64" fn w_qi(
        _this: usize,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            std::ptr::write_unaligned(out, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn w_add_ref(this: usize) -> u32 {
        let cb = &*(this as *const WatchedCb);
        cb.add_refs.fetch_add(1, Ordering::AcqRel);
        let refs = cb.refs.fetch_add(1, Ordering::AcqRel) + 1;
        let swap = cb.swap_vtbl_on_addref.swap(0, Ordering::AcqRel);
        if swap != 0 {
            cb.vtbl.store(swap, Ordering::Release);
        }
        let slot = cb.tamper_slot_on_addref.swap(0, Ordering::AcqRel);
        if slot != 0 {
            (&*cb.mutable_vtbl)[slot].store(cb.tamper_target, Ordering::Release);
        }
        refs
    }

    unsafe extern "win64" fn w_release(this: usize) -> u32 {
        let cb = &*(this as *const WatchedCb);
        cb.releases.fetch_add(1, Ordering::AcqRel);
        cb.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn w_get_params(
        this: usize,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        let cb = &*(this as *const WatchedCb);
        cb.get_params_calls.fetch_add(1, Ordering::AcqRel);
        if !flags.is_null() {
            flags.write_unaligned(cb.params_flags.load(Ordering::Acquire));
        }
        if !queue.is_null() {
            queue.write_unaligned(cb.params_queue.load(Ordering::Acquire));
        }
        let slot = cb.tamper_slot_on_params.swap(0, Ordering::AcqRel);
        if slot != 0 {
            (&*cb.mutable_vtbl)[slot].store(cb.tamper_target, Ordering::Release);
        }
        S_OK
    }

    unsafe extern "win64" fn w_invoke(this: usize, _result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const WatchedCb);
        cb.invokes.fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    unsafe extern "win64" fn w_stale_release(this: usize) -> u32 {
        let cb = &*(this as *const WatchedCb);
        cb.stale_releases.fetch_add(1, Ordering::AcqRel);
        0
    }

    unsafe extern "win64" fn w_stale_invoke(this: usize, _result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const WatchedCb);
        cb.stale_invokes.fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct HeapCb {
        vtbl: AtomicUsize,
        hits: *const AtomicU32,
    }

    unsafe extern "win64" fn heap_add_ref(this: usize) -> u32 {
        let cb = &*(this as *const HeapCb);
        (&*cb.hits).fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn heap_release(this: usize) -> u32 {
        let cb = &*(this as *const HeapCb);
        (&*cb.hits).fetch_add(1, Ordering::AcqRel);
        0
    }

    unsafe extern "win64" fn heap_invoke(this: usize, _result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const HeapCb);
        (&*cb.hits).fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    unsafe {
        static BASE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let base = BASE_VTBL.get_or_init(|| {
            register_vtable([
                w_qi as *const () as usize,
                w_add_ref as *const () as usize,
                w_release as *const () as usize,
                w_get_params as *const () as usize,
                w_invoke as *const () as usize,
            ])
        });
        static STALE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let stale = STALE_VTBL.get_or_init(|| {
            register_vtable([
                w_qi as *const () as usize,
                w_add_ref as *const () as usize,
                w_stale_release as *const () as usize,
                w_get_params as *const () as usize,
                w_stale_invoke as *const () as usize,
            ])
        });
        static HEAP_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let heap_vtbl = HEAP_VTBL.get_or_init(|| {
            register_vtable([
                0,
                heap_add_ref as *const () as usize,
                heap_release as *const () as usize,
                0,
                heap_invoke as *const () as usize,
            ])
        });

        let mut_vtbl = Box::new([
            AtomicUsize::new(base[0]),
            AtomicUsize::new(base[1]),
            AtomicUsize::new(base[2]),
            AtomicUsize::new(base[3]),
            AtomicUsize::new(base[4]),
        ]);
        let mut_vtbl_ptr = std::ptr::addr_of!(*mut_vtbl);
        let cb = Box::new(WatchedCb {
            vtbl: AtomicUsize::new(mut_vtbl_ptr as usize),
            refs: AtomicU32::new(1),
            add_refs: AtomicU32::new(0),
            releases: AtomicU32::new(0),
            get_params_calls: AtomicU32::new(0),
            invokes: AtomicU32::new(0),
            stale_releases: AtomicU32::new(0),
            stale_invokes: AtomicU32::new(0),
            swap_vtbl_on_addref: AtomicUsize::new(0),
            tamper_slot_on_addref: AtomicUsize::new(0),
            tamper_slot_on_params: AtomicUsize::new(0),
            params_flags: AtomicU32::new(0),
            params_queue: AtomicU32::new(MFASYNC_CALLBACK_QUEUE_STANDARD),
            tamper_target: stale[4],
            mutable_vtbl: mut_vtbl_ptr,
        });
        let cb_ptr = std::ptr::addr_of!(*cb) as *mut c_void;

        // 1. AddRef mutates Invoke slot: retain fails and balances Release on intact slot 2.
        cb.tamper_slot_on_addref.store(4, Ordering::Release);
        let mut res = null_mut();
        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), E_INVALIDARG);
        assert!(res.is_null());
        assert_eq!(cb.add_refs.load(Ordering::Acquire), 1);
        assert_eq!(cb.releases.load(Ordering::Acquire), 1);
        assert_eq!(cb.refs.load(Ordering::Acquire), 1);
        assert_eq!(cb.stale_releases.load(Ordering::Acquire), 0);
        mut_vtbl[4].store(base[4], Ordering::Release);

        // 2. AddRef swaps vtable: retain fails and Drop does not call stale Release.
        cb.swap_vtbl_on_addref.store(stale.as_ptr() as usize, Ordering::Release);
        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), E_INVALIDARG);
        assert!(res.is_null());
        assert_eq!(cb.releases.load(Ordering::Acquire), 1);
        assert_eq!(cb.stale_releases.load(Ordering::Acquire), 0);
        cb.vtbl.store(mut_vtbl_ptr as usize, Ordering::Release);
        cb.refs.store(1, Ordering::Release);

        assert_eq!(rtworkq::RtwqStartup(), S_OK);

        // 3. Native AsyncResultObj revalidates its original CallbackWatch before reacquiring.
        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), S_OK);
        let add_before = cb.add_refs.load(Ordering::Acquire);
        let params_before = cb.get_params_calls.load(Ordering::Acquire);
        let invokes_before = cb.invokes.load(Ordering::Acquire);
        cb.vtbl.store(stale.as_ptr() as usize, Ordering::Release);
        let mut key = 0u64;
        assert_eq!(invoke_callback(res), E_INVALIDARG);
        assert_eq!(put_work_item_ex2(MFASYNC_CALLBACK_QUEUE_STANDARD, 0, res), E_INVALIDARG);
        assert_eq!(validate_target(res), Err(E_INVALIDARG));
        assert_eq!(schedule_work_item_ex(res, -10, &mut key), E_INVALIDARG);
        assert_eq!(key, 0);
        assert_eq!(cb.add_refs.load(Ordering::Acquire), add_before);
        assert_eq!(cb.get_params_calls.load(Ordering::Acquire), params_before);
        assert_eq!(cb.invokes.load(Ordering::Acquire), invokes_before);
        assert_eq!(cb.stale_invokes.load(Ordering::Acquire), 0);
        assert_eq!(com_call_release(res), 0);
        assert_eq!(cb.stale_releases.load(Ordering::Acquire), 0);
        cb.vtbl.store(mut_vtbl_ptr as usize, Ordering::Release);
        cb.refs.store(1, Ordering::Release);

        // 4. Heap-allocated callback freed/reused after create_async_result is rejected.
        let heap_hits = AtomicU32::new(0);
        let view = crate::heap::ProcessView::new(std::mem::size_of::<HeapCb>()).unwrap();
        std::ptr::write(
            view.as_ptr().cast::<HeapCb>(),
            HeapCb {
                vtbl: AtomicUsize::new(heap_vtbl.as_ptr() as usize),
                hits: std::ptr::addr_of!(heap_hits),
            },
        );
        let mut heap_res = null_mut();
        assert_eq!(create_async_result(null_mut(), view.as_ptr(), null_mut(), &mut heap_res), S_OK);
        assert_eq!(heap_hits.load(Ordering::Acquire), 1);
        drop(view);
        let replacement = crate::heap::ProcessView::new(std::mem::size_of::<HeapCb>()).unwrap();
        std::ptr::write(
            replacement.as_ptr().cast::<HeapCb>(),
            HeapCb {
                vtbl: AtomicUsize::new(heap_vtbl.as_ptr() as usize),
                hits: std::ptr::addr_of!(heap_hits),
            },
        );
        assert_eq!(invoke_callback(heap_res), E_INVALIDARG);
        assert_eq!(validate_target(heap_res), Err(E_INVALIDARG));
        assert_eq!(com_call_release(heap_res), 0);
        assert_eq!(heap_hits.load(Ordering::Acquire), 1);
        drop(replacement);

        // 5. GetParameters tampering rejects both invoke_callback and serial put_work_item_ex2.
        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), S_OK);
        cb.tamper_slot_on_params.store(4, Ordering::Release);
        assert_eq!(invoke_callback(res), E_POINTER);
        assert_eq!(cb.invokes.load(Ordering::Acquire), invokes_before);
        assert_eq!(cb.stale_invokes.load(Ordering::Acquire), 0);
        mut_vtbl[4].store(base[4], Ordering::Release);

        let mut serial = 0u32;
        assert_eq!(allocate_serial_work_queue(MFASYNC_CALLBACK_QUEUE_STANDARD, &mut serial), S_OK);
        cb.params_flags.store(MFASYNC_REPLY_CALLBACK, Ordering::Release);
        cb.params_queue.store(serial, Ordering::Release);
        cb.tamper_slot_on_params.store(4, Ordering::Release);
        assert_eq!(put_work_item_ex2(serial, 0, res), E_POINTER);
        assert_eq!(cb.invokes.load(Ordering::Acquire), invokes_before);
        assert_eq!(cb.stale_invokes.load(Ordering::Acquire), 0);
        mut_vtbl[4].store(base[4], Ordering::Release);
        cb.params_flags.store(0, Ordering::Release);
        cb.params_queue.store(MFASYNC_CALLBACK_QUEUE_STANDARD, Ordering::Release);
        assert_eq!(com_call_release(res), 0);
        assert_eq!(rtworkq::RtwqUnlockWorkQueue(serial), S_OK);

        // 6. Replacement while queued blocks AsyncTarget::invoke and CallbackRef::drop.
        let mut priv_q = 0u32;
        assert_eq!(rtworkq::RtwqAllocateWorkQueue(rtworkq::RTWQ_STANDARD_WORKQUEUE, &mut priv_q), S_OK);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let limit = Duration::from_secs(3);

        let mut blocker_ar = null_mut();
        assert_eq!(create_async_result(null_mut(), null_mut(), null_mut(), &mut blocker_ar), S_OK);
        let blocker_ev = crate::kernel32::threads::CreateEventW(null_mut(), 0, 0, std::ptr::null());
        assert!(!blocker_ev.is_null());
        (*blocker_ar.cast::<AsyncResultObj>()).pub_hdr.h_event.store(blocker_ev as usize, Ordering::Release);
        assert_eq!(
            queue_control_item(
                priv_q,
                blocker_ar,
                Box::new(move || {
                    let _ = entered_tx.send(());
                    gate_rx.recv_timeout(limit).map_or(E_FAIL, |()| S_OK)
                }),
                Box::new(|| {}),
            ),
            S_OK
        );
        assert_eq!(com_call_release(blocker_ar), 1);
        entered_rx.recv_timeout(limit).unwrap();

        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), S_OK);
        assert_eq!(put_work_item_ex2(priv_q, 0, res), S_OK);
        assert_eq!(com_call_release(res), 1);

        let mut sentinel_ar = null_mut();
        assert_eq!(create_async_result(null_mut(), null_mut(), null_mut(), &mut sentinel_ar), S_OK);
        let sentinel_ev = crate::kernel32::threads::CreateEventW(null_mut(), 0, 0, std::ptr::null());
        assert!(!sentinel_ev.is_null());
        (*sentinel_ar.cast::<AsyncResultObj>()).pub_hdr.h_event.store(sentinel_ev as usize, Ordering::Release);
        assert_eq!(
            queue_control_item(
                priv_q,
                sentinel_ar,
                Box::new(|| S_OK),
                Box::new(move || {
                    let _ = done_tx.send(());
                }),
            ),
            S_OK
        );
        assert_eq!(com_call_release(sentinel_ar), 1);

        // Swap the callback's vtable before the queued target runs.
        cb.vtbl.store(stale.as_ptr() as usize, Ordering::Release);
        gate_tx.send(()).unwrap();
        done_rx.recv_timeout(limit).unwrap();

        assert_eq!(cb.invokes.load(Ordering::Acquire), invokes_before);
        assert_eq!(cb.stale_invokes.load(Ordering::Acquire), 0);
        assert_eq!(cb.stale_releases.load(Ordering::Acquire), 0);
        assert_eq!(rtworkq::RtwqUnlockWorkQueue(priv_q), S_OK);
        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
    }
}

#[test]
fn optional_get_parameters_and_foreign_addref_tampering() {
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::misc::rtworkq;
    use std::ptr::null_mut;

    #[repr(C)]
    struct OptionalParamsCb {
        vtbl: AtomicUsize,
        refs: AtomicU32,
        add_refs: AtomicU32,
        invoked: AtomicU32,
        done_mu: Mutex<u32>,
        done_cv: Condvar,
    }

    unsafe extern "win64" fn opt_add_ref(this: usize) -> u32 {
        let cb = &*(this as *const OptionalParamsCb);
        cb.add_refs.fetch_add(1, Ordering::AcqRel);
        cb.refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn opt_release(this: usize) -> u32 {
        let cb = &*(this as *const OptionalParamsCb);
        cb.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn opt_invoke(this: usize, _result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const OptionalParamsCb);
        let count = cb.invoked.fetch_add(1, Ordering::AcqRel) + 1;
        let mut done = cb.done_mu.lock().unwrap_or_else(|e| e.into_inner());
        *done = count;
        cb.done_cv.notify_all();
        S_OK
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct ForeignTamperingResult {
        hdr: MfAsyncResultHeader,
        refs: AtomicU32,
        tamper_cb: AtomicUsize,
        replacement_vtbl: usize,
    }

    unsafe extern "win64" fn f_qi(
        _this: usize,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            std::ptr::write_unaligned(out, null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn f_add_ref(this: usize) -> u32 {
        let ar = &*(this as *const ForeignTamperingResult);
        let refs = ar.refs.fetch_add(1, Ordering::AcqRel) + 1;
        let cb = ar.tamper_cb.swap(0, Ordering::AcqRel);
        if cb != 0 {
            (&*(cb as *const OptionalParamsCb))
                .vtbl
                .store(ar.replacement_vtbl, Ordering::Release);
        }
        refs
    }

    unsafe extern "win64" fn f_release(this: usize) -> u32 {
        let ar = &*(this as *const ForeignTamperingResult);
        ar.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    fn wait_for(cb: &OptionalParamsCb, expected: u32) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut done = cb.done_mu.lock().unwrap_or_else(|e| e.into_inner());
        while *done < expected {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for optional GetParameters callback");
            done = cb.done_cv.wait_timeout(done, rem).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    unsafe {
        static OPT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let opt_vtbl = OPT_VTBL.get_or_init(|| {
            register_vtable([
                0,
                opt_add_ref as *const () as usize,
                opt_release as *const () as usize,
                0,
                opt_invoke as *const () as usize,
            ])
        });
        static ALT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let alt_vtbl = ALT_VTBL.get_or_init(|| {
            register_vtable([
                0,
                opt_add_ref as *const () as usize,
                opt_release as *const () as usize,
                0,
                opt_invoke as *const () as usize,
            ])
        });
        static BAD_PARAMS_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let bad_params_vtbl = BAD_PARAMS_VTBL.get_or_init(|| {
            let mut slots = [
                0,
                opt_add_ref as *const () as usize,
                opt_release as *const () as usize,
                0,
                opt_invoke as *const () as usize,
            ];
            let _ = register_vtable(slots);
            slots[3] = 0x1234;
            slots
        });
        static FOREIGN_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let foreign_vtbl = FOREIGN_VTBL.get_or_init(|| {
            register_vtable([
                f_qi as *const () as usize,
                f_add_ref as *const () as usize,
                f_release as *const () as usize,
            ])
        });

        let cb = Box::new(OptionalParamsCb {
            vtbl: AtomicUsize::new(opt_vtbl.as_ptr() as usize),
            refs: AtomicU32::new(1),
            add_refs: AtomicU32::new(0),
            invoked: AtomicU32::new(0),
            done_mu: Mutex::new(0),
            done_cv: Condvar::new(),
        });
        let cb_ptr = std::ptr::addr_of!(*cb) as *mut c_void;

        assert_eq!(callback_preferred_queue(cb_ptr), MFASYNC_CALLBACK_QUEUE_STANDARD);

        // Non-zero invalid GetParameters slot is still rejected.
        let bad_cb = Box::new(OptionalParamsCb {
            vtbl: AtomicUsize::new(bad_params_vtbl.as_ptr() as usize),
            refs: AtomicU32::new(1),
            add_refs: AtomicU32::new(0),
            invoked: AtomicU32::new(0),
            done_mu: Mutex::new(0),
            done_cv: Condvar::new(),
        });
        let mut res = null_mut();
        assert_eq!(
            create_async_result(
                null_mut(),
                std::ptr::addr_of!(*bad_cb) as *mut c_void,
                null_mut(),
                &mut res,
            ),
            E_INVALIDARG
        );
        assert!(res.is_null());

        assert_eq!(rtworkq::RtwqStartup(), S_OK);

        // Optional NULL GetParameters works on standard and serial work queues.
        assert_eq!(create_async_result(null_mut(), cb_ptr, null_mut(), &mut res), S_OK);
        assert_eq!(invoke_callback(res), S_OK);
        wait_for(&cb, 1);

        let mut serial = 0u32;
        assert_eq!(allocate_serial_work_queue(MFASYNC_CALLBACK_QUEUE_STANDARD, &mut serial), S_OK);
        assert_eq!(put_work_item_ex2(serial, 0, res), S_OK);
        wait_for(&cb, 2);
        let deadline = Instant::now() + Duration::from_secs(3);
        while cb.refs.load(Ordering::Acquire) != 2 {
            assert!(Instant::now() < deadline, "worker did not release queued result");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rtworkq::RtwqUnlockWorkQueue(serial), S_OK);
        assert_eq!(com_call_release(res), 0);
        assert_eq!(cb.refs.load(Ordering::Acquire), 1);

        // Foreign MFASYNCRESULT with optional GetParameters callback + hEvent signals both.
        let event = CreateEventW(null_mut(), 1, 0, std::ptr::null());
        assert!(!event.is_null());
        let foreign = Box::new(ForeignTamperingResult {
            hdr: MfAsyncResultHeader {
                vtbl: foreign_vtbl.as_ptr(),
                overlapped: std::cell::UnsafeCell::new([0u8; 32]),
                p_callback: cb_ptr as usize,
                hr_status_result: AtomicI32::new(S_OK),
                dw_bytes_transferred: AtomicU32::new(0),
                h_event: AtomicUsize::new(event as usize),
            },
            refs: AtomicU32::new(1),
            tamper_cb: AtomicUsize::new(0),
            replacement_vtbl: alt_vtbl.as_ptr() as usize,
        });
        let foreign_ptr = std::ptr::addr_of!(*foreign) as *mut c_void;
        assert_eq!(invoke_callback(foreign_ptr), S_OK);
        wait_for(&cb, 3);
        assert_eq!(WaitForSingleObject(event, 3000), 0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while foreign.refs.load(Ordering::Acquire) != 1 || cb.refs.load(Ordering::Acquire) != 1 {
            assert!(Instant::now() < deadline, "foreign result or callback leaked reference");
            std::thread::sleep(Duration::from_millis(2));
        }

        // Foreign MFASYNCRESULT::AddRef swapping callback vtable rejects before callback AddRef.
        let add_before = cb.add_refs.load(Ordering::Acquire);
        foreign.tamper_cb.store(cb_ptr as usize, Ordering::Release);
        assert_eq!(invoke_callback(foreign_ptr), E_INVALIDARG);
        assert_eq!(cb.add_refs.load(Ordering::Acquire), add_before);
        assert_eq!(cb.invoked.load(Ordering::Acquire), 3);
        assert_eq!(foreign.refs.load(Ordering::Acquire), 1);

        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
        assert_eq!(CloseHandle(event), 1);
    }
}
