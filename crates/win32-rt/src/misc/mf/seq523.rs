//! Restricted in-process implementation of `mf.dll!MFCreateSequencerSourceRemoteStream`.
//!
//! # Static factual ABI evidence (AMD64 retail Windows 11 `10.0.22621.382`)
//! - `mf.dll` ordinal 63 `MFCreateSequencerSourceRemoteStream` forwards to
//!   `MFCORE.MFCreateSequencerSourceRemoteStream`.
//! - `mfcore.dll` RVA `0x22d0d0` (`MFCreateSequencerSourceRemoteStream`): tail-jumps to
//!   `0x22c1c8` (`CSeqSourceRemoteStream::CreateInstance`):
//!   `HRESULT WINAPI MFCreateSequencerSourceRemoteStream(IMFMediaStream *pStream, IMFSequencerRemoteStreamCallback *pCallback, IMFMediaStream **ppRemoteStream);`
//! - `0x22c1c8` (`CSeqSourceRemoteStream::CreateInstance`):
//!   - Null `ppRemoteStream` returns `E_INVALIDARG` (`0x80070057`).
//!   - Allocates `0xd8`-byte `CSeqSourceRemoteStream`, constructs via `0x22bf04`:
//!     - Primary vtable (`+0x00`, `0x326450`): `IMFMediaStream` (10 slots, inherits `IMFMediaEventGenerator`).
//!     - Secondary vtable (`+0x08`, `0x3263f0`): `IMFShutdown` (5 slots, `W7` `this - 8` thunks).
//!     - Retains `pStream` (`AddRef`), registers `pCallback` in the process-local
//!       `IGlobalInterfaceTable` (`CGITPtr::Set` `0x5b35c`) with
//!       `IID_IMFSequencerRemoteStreamCallback = {994E23AE-19CB-4DE1-A64C-ACF2EDCBE59E}` (`0x33ef10`),
//!       initializes an internal `CMFMediaEventGenerator`, and starts event pumping via
//!       `pStream->BeginGetEvent(&m_OnStreamEvent, NULL)` (`0x22bfca`).
//! - `0x22c9e0` (`QueryInterface`):
//!   - Null `ppv` returns `E_INVALIDARG`; otherwise zeroes `*ppv`.
//!   - `IID_IMFMediaStream` (`D182108F-4EC6-443F-AA42-A71106EC825F`),
//!     `IID_IMFMediaEventGenerator` (`2CD0BD52-BCD5-4B89-B62C-EADC0C031E7D`), and
//!     `IID_IUnknown` return slot 0 (`this`).
//!   - `IID_IMFShutdown` (`97EC2EA4-0E42-4937-97AC-9D6D328824E1`) returns slot 1 (`this + 8`).
//!   - Any other IID returns `E_NOINTERFACE`.
//! - `0x22c6b0` (`OnStreamEvent`, invoked by `OnStreamEventAsyncCallback::Invoke` `0x22c690`,
//!   `GetParameters` `0xc3390` -> `flags = 0`, `queue = MFASYNC_CALLBACK_QUEUE_RT (2)`):
//!   - Exits if shut down.
//!   - Calls `pStream->EndGetEvent(pAsyncResult, &pEvent)` (slot 5) and `pEvent->GetType(&met)` (slot 33).
//!   - If `met == ME_MEDIA_SAMPLE` (`0xd5 = 213`): bypasses `TranslateEvent` and queues `pEvent`
//!     directly onto the internal event generator.
//!   - Otherwise resolves `pCallback` from GIT (`IID_IMFSequencerRemoteStreamCallback`), calls
//!     slot 3 `TranslateEvent(pEvent, &status, &pTranslatedEvent)` (verified via
//!     `CSeqSourceStream::TranslateEvent` `0x22cf40` -> `CSeqSourceWrap::TranslateEvent` `0x2f96c`
//!     and `TranslateStreamStarted` `0x8cce8`):
//!     - `status == 3`: queues `pTranslatedEvent`.
//!     - `status == 1`: queues original `pEvent`.
//!     - Any other status (e.g. `2` = suppress/drop): queues nothing and continues pumping.
//!   - On any failure (`EndGetEvent`, `GetType`, GIT lookup, `TranslateEvent`), stops pumping
//!     without re-arming. Otherwise re-arms `pStream->BeginGetEvent(...)`.
//! - `0x22cc10` (`RequestSample`):
//!   - Returns `MF_E_SHUTDOWN` (`0xC00D3E85`) if shut down, `MF_E_END_OF_STREAM` (`0xC00D3E84`) if
//!     underlying stream is absent, else forwards `pStream->RequestSample(pToken)` (slot 9).
//! - `0x22cdf0` (`Shutdown`):
//!   - Revokes GIT callback, shuts down internal event generator, releases and clears `pStream`,
//!     returns `S_OK`. (Retail omits setting its shutdown flag `0x40(this)` and omits locking; this
//!     implementation sets `shutdown = true` under mutex so post-`Shutdown` calls return
//!     `MF_E_SHUTDOWN` cleanly and never race on a null stream.)
//! - `0xc3e20` (`GetMediaSource`) -> `E_NOTIMPL`; `0xc3e90` (`GetStreamDescriptor`) -> `E_NOTIMPL`.
//! - `0xc3e80` (`GetShutdownStatus`): retail returns `S_OK` without writing `*pStatus`; this
//!   implementation enforces the documented `IMFShutdown::GetShutdownStatus` contract
//!   (`MF_E_INVALIDREQUEST` before `Shutdown`, `MFSHUTDOWN_COMPLETED (1)` + `S_OK` after).
//!
//! # Scope & Safety Invariants
//! - Strictly in-process, caller-supplied `IMFMediaStream*` and `IMFSequencerRemoteStreamCallback*`;
//!   no PMP, no out-of-process proxies, no CLSID activation outside the builtin process-local GIT.
//! - Multi-interface `PrivateComTable<RemoteStreamState, 2>` + one-shot `Weak`-backed pump
//!   callbacks in `PrivateComTable<PumpCallbackState>` (preventing COM reference cycles and replay).
//! - Every guest COM pointer is guarded with `MethodWatch`; caller inputs/outputs are validated
//!   with `InputWatch` / `OutputSpan`; no guest method or `Release` is ever called under a lock.
//! - Callback affinity is enforced via the builtin `IGlobalInterfaceTable` (`CLSID_StdGlobalInterfaceTable`
//!   obtained directly through `ole32::builtin::Ole32DllGetClassObject`, immune to `TreatAs` /
//!   `CoRegisterClassObject` hijacking); source stream affinity requires the owning apartment or
//!   `IID_IAgileObject`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock, Weak};
use std::thread::ThreadId;

use super::{
    IID_IMFMediaStream, ME_END_OF_STREAM, ME_ERROR, ME_MEDIA_SAMPLE, ME_STREAM_PAUSED,
    ME_STREAM_STOPPED, MF_E_END_OF_STREAM,
};
use crate::com::private::PrivateComTable;
use crate::com::{
    com_call_slot, guid, register_vtable_once, ComPtr, Guid, IID_IAgileObject, IID_IUnknown,
};
use crate::heap::OutputSpan;
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::{InputWatch, MethodWatch};
use crate::misc::combase::{current_apartment_id, ApartmentId};
use crate::misc::mfplat::async_work::{async_extension, create_leased_result, StateLease};
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAsyncCallback, IID_IMFMediaEventGenerator, IID_IMFShutdown, MFCreateMediaEvent,
    MFInvokeCallback, MFASYNC_CALLBACK_QUEUE_RT, MF_EVENT_FLAG_NO_WAIT, MF_E_INVALIDREQUEST,
    MF_E_MULTIPLE_SUBSCRIBERS, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE, MF_E_SHUTDOWN,
};
use crate::misc::ole32::builtin::Ole32DllGetClassObject;
use crate::misc::ole32::thread_state_closing;
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};

// ============================================================================
// Constants & Bounded Resource Caps
// ============================================================================

/// Verified retail `mfcore.dll` (`0x33ef10`): `IID_IMFSequencerRemoteStreamCallback`.
pub(super) const IID_IMF_SEQUENCER_REMOTE_STREAM_CALLBACK: Guid =
    guid("994e23ae-19cb-4de1-a64c-acf2edcbe59e");

const CLSID_STD_GLOBAL_INTERFACE_TABLE: Guid = guid("00000323-0000-0000-c000-000000000046");
const IID_IGLOBAL_INTERFACE_TABLE: Guid = guid("00000146-0000-0000-c000-000000000046");
const IID_ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");

const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01F0u32 as HRESULT;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010Eu32 as HRESULT;

/// `MEStreamTick` (`mfobjects.h`, satisfies an outstanding `RequestSample` like `MEMediaSample`).
const ME_STREAM_TICK: u32 = 214;

/// `MF_SEQUENCER_TRANSLATEEVENT_STATUS` values verified in `mfcore.dll` (`0x22c954`, `0x2f9ab`,
/// `0x2faab`, `0x8cdef`).
const TRANSLATE_STATUS_ORIGINAL: u32 = 1;
const TRANSLATE_STATUS_TRANSLATED: u32 = 3;

/// `MFSHUTDOWN_COMPLETED` (`mfidl.h`).
const MFSHUTDOWN_COMPLETED: u32 = 1;

const PROPVARIANT_SIZE: usize = 24;
const VT_DISPATCH: u16 = 9;
const VT_UNKNOWN: u16 = 13;

// Bounded resource limits.
const MAX_LIVE_REMOTE_STREAMS: usize = 256;
const MAX_LIVE_PUMP_CALLBACKS: usize = 1024;
const MAX_QUEUED_EVENTS: usize = 128;
const MAX_PENDING_SAMPLE_REQUESTS: usize = 64;
const MAX_IN_FLIGHT_REQUESTS: usize = 16;
const MAX_SYNC_PUMP_STEPS: usize = 64;

const IFACE_COUNT: usize = 2;
const IFACE_STREAM: usize = 0;
const IFACE_SHUTDOWN: usize = 1;

// ============================================================================
// Private COM Tables & Checked Guest Memory Helpers
// ============================================================================

struct RemoteStreamComTable(PrivateComTable<RemoteStreamState, IFACE_COUNT>);

static LIVE_REMOTE_STREAMS: LazyLock<RemoteStreamComTable> =
    LazyLock::new(|| RemoteStreamComTable(PrivateComTable::new(MAX_LIVE_REMOTE_STREAMS)));

static LIVE_PUMP_CALLBACKS: LazyLock<PrivateComTable<PumpCallbackState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PUMP_CALLBACKS));

static NEXT_STREAM_ID: AtomicU64 = AtomicU64::new(1);

impl RemoteStreamComTable {
    #[inline]
    fn base(this: *mut c_void, slot: usize) -> *mut c_void {
        (this as usize).saturating_sub(slot * size_of::<usize>()) as *mut c_void
    }

    unsafe fn pin(
        &self,
        this: *mut c_void,
        slot: usize,
    ) -> Option<(*mut c_void, Arc<RemoteStreamState>)> {
        let base = Self::base(this, slot);
        Some((base, self.0.pin(base)?))
    }

    unsafe fn add_ref(&self, this: *mut c_void, slot: usize) -> u32 {
        self.0.add_ref(Self::base(this, slot))
    }

    unsafe fn release(
        &self,
        this: *mut c_void,
        slot: usize,
    ) -> (u32, Option<Arc<RemoteStreamState>>) {
        self.0.release(Self::base(this, slot))
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        iface_slot: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        // Retail `0x22c9e3`: null `ppv` returns `E_INVALIDARG`.
        if ppv.is_null() {
            return E_INVALIDARG;
        }
        let Some(out_span) =
            OutputSpan::capture(ppv as usize, size_of::<*mut c_void>(), writable_guest_span)
        else {
            return E_POINTER;
        };
        // Snapshot `riid` before zeroing `*ppv` so `riid == ppv` aliasing is safe.
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                let _ = out_span.publish(None, || ppv.write_unaligned(null_mut()));
                return hr;
            }
        };
        if !out_span.publish(None, || ppv.write_unaligned(null_mut())) {
            return E_POINTER;
        }
        let Some((base, state)) = self.pin(this, iface_slot) else {
            return E_INVALIDARG;
        };
        let target_slot = if iid == IID_IUnknown
            || iid == IID_IMFMediaEventGenerator
            || iid == IID_IMFMediaStream
        {
            IFACE_STREAM
        } else if iid == IID_IMFShutdown {
            IFACE_SHUTDOWN
        } else {
            return E_NOINTERFACE;
        };
        if self.0.add_ref_pinned(base, &state) == 0 {
            return E_INVALIDARG;
        }
        let iface_ptr = base.cast::<usize>().add(target_slot).cast::<c_void>();
        if !out_span.publish(None, || ppv.write_unaligned(iface_ptr)) {
            let (_, dropped) = self.0.release(base);
            drop(dropped);
            return E_POINTER;
        }
        S_OK
    }
}

#[inline]
fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_REMOTE_STREAMS.0.overlaps_any(addr, len) || LIVE_PUMP_CALLBACKS.overlaps_any(addr, len)
}

#[inline]
fn writable_guest_span(addr: usize, len: usize) -> bool {
    addr != 0
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
fn writable_guest_out_ptr(ptr: *mut *mut c_void) -> bool {
    writable_guest_span(ptr as usize, size_of::<*mut c_void>())
}

unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let watch = InputWatch::capture(ptr as usize, size_of::<Guid>())?;
    if !watch.live() {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

// ============================================================================
// Builtin Process-Local Global Interface Table (No TreatAs / Class Hijacking)
// ============================================================================

/// Obtains the permanent builtin `IGlobalInterfaceTable` singleton directly through
/// `ole32::builtin::Ole32DllGetClassObject`, bypassing registry `TreatAs` and
/// `CoRegisterClassObject` hooks.
unsafe fn builtin_git() -> Result<*mut c_void, HRESULT> {
    static GIT_PTR: OnceLock<usize> = OnceLock::new();
    if let Some(&ptr) = GIT_PTR.get() {
        return Ok(ptr as *mut c_void);
    }
    let mut cf_raw: *mut c_void = null_mut();
    let clsid_bytes = CLSID_STD_GLOBAL_INTERFACE_TABLE.to_bytes();
    let cf_iid_bytes = IID_ICLASS_FACTORY.to_bytes();
    let hr = Ole32DllGetClassObject(clsid_bytes.as_ptr(), cf_iid_bytes.as_ptr(), &mut cf_raw);
    if hr < 0 {
        return Err(hr);
    }
    let Some(cf) = ComPtr::from_raw(cf_raw) else {
        return Err(E_UNEXPECTED);
    };
    let mut git_raw: *mut c_void = null_mut();
    let git_iid_bytes = IID_IGLOBAL_INTERFACE_TABLE.to_bytes();
    // IClassFactory::CreateInstance (slot 3)
    let hr = com_call_slot(
        cf.as_ptr(),
        3,
        0,
        git_iid_bytes.as_ptr() as u64,
        (&mut git_raw as *mut *mut c_void) as u64,
    );
    drop(cf);
    if hr < 0 {
        return Err(hr);
    }
    if git_raw.is_null() {
        return Err(E_UNEXPECTED);
    }
    let _ = GIT_PTR.set(git_raw as usize);
    Ok(git_raw)
}

unsafe fn git_register_callback(callback: *mut c_void) -> Result<u32, HRESULT> {
    let git = builtin_git()?;
    let mut cookie: u32 = 0;
    // IGlobalInterfaceTable::RegisterInterfaceInGlobal (slot 3)
    let hr = com_call_slot(
        git,
        3,
        callback as u64,
        (&IID_IMF_SEQUENCER_REMOTE_STREAM_CALLBACK as *const Guid) as u64,
        (&mut cookie as *mut u32) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    if cookie == 0 {
        return Err(E_UNEXPECTED);
    }
    Ok(cookie)
}

unsafe fn git_revoke_callback(cookie: u32) -> HRESULT {
    let Ok(git) = builtin_git() else {
        return E_UNEXPECTED;
    };
    // IGlobalInterfaceTable::RevokeInterfaceFromGlobal (slot 4)
    com_call_slot(git, 4, cookie as u64, 0, 0)
}

unsafe fn git_get_callback(cookie: u32) -> Result<ScopedGitCallbackRef, HRESULT> {
    let git = builtin_git()?;
    let mut raw_cb: *mut c_void = null_mut();
    // IGlobalInterfaceTable::GetInterfaceFromGlobal (slot 5)
    let hr = com_call_slot(
        git,
        5,
        cookie as u64,
        (&IID_IMF_SEQUENCER_REMOTE_STREAM_CALLBACK as *const Guid) as u64,
        (&mut raw_cb as *mut *mut c_void) as u64,
    );
    if hr < 0 {
        if !raw_cb.is_null() {
            if let Ok(rel) = MethodWatch::capture(raw_cb, [2]).and_then(|w| w.target(2)) {
                let _ = crate::call_guest8(rel, raw_cb as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
        return Err(hr);
    }
    ScopedGitCallbackRef::adopt_owned(raw_cb)
}

struct GitCookieGuard {
    cookie: Option<u32>,
}

impl GitCookieGuard {
    fn new(cookie: u32) -> Self {
        Self {
            cookie: Some(cookie),
        }
    }

    fn take(mut self) -> u32 {
        self.cookie.take().unwrap_or(0)
    }
}

impl Drop for GitCookieGuard {
    fn drop(&mut self) {
        if let Some(cookie) = self.cookie.take() {
            unsafe {
                let _ = git_revoke_callback(cookie);
            }
        }
    }
}

// ============================================================================
// MethodWatch-Guarded Guest COM Wrappers (Drop Always Runs Without Locks)
// ============================================================================

/// Owned reference to the caller-supplied in-process `IMFMediaStream*`.
struct StreamLease {
    ptr: usize,
    /// Slots: QI (0), AddRef (1), Release (2), BeginGetEvent (4), EndGetEvent (5), RequestSample (9).
    watch: MethodWatch<6>,
    owner_apt: ApartmentId,
}

// The final remote Release can arrive on a foreign thread. Keep a non-agile
// source in the originating apartment until it can be released there, just
// as the GIT does for the translation callback. A call pins its own lease.
static BOUND_STREAMS: Mutex<Vec<Arc<StreamLease>>> = Mutex::new(Vec::new());

pub(in crate::misc) fn retire_streams(owner: ApartmentId) {
    let retired: Vec<_> = crate::thread::defer_lock(&BOUND_STREAMS)
        .extract_if(.., |s| s.owner_apt == owner)
        .collect();
    drop(retired);
}

enum SafeStreamRef {
    Agile(Arc<StreamLease>),
    Bound(ApartmentId, Weak<StreamLease>),
}

impl SafeStreamRef {
    #[inline]
    fn lease(&self) -> Result<Arc<StreamLease>, HRESULT> {
        let current = current_apartment_id().ok_or(CO_E_NOTINITIALIZED)?;
        match self {
            Self::Agile(source) => Ok(source.clone()),
            Self::Bound(owner, source) if *owner == current => source.upgrade().ok_or(MF_E_SHUTDOWN),
            Self::Bound(..) => Err(RPC_E_WRONG_THREAD),
        }
    }

    unsafe fn retain(
        ptr: *mut c_void,
        watch: MethodWatch<6>,
        owner_apt: ApartmentId,
        agile: bool,
    ) -> Result<Self, HRESULT> {
        let add_ref_fn = watch.target(1)?;
        let _ = watch.target(2)?;
        let _ = watch.target(4)?;
        let _ = watch.target(5)?;
        let _ = watch.target(9)?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Arc::new(StreamLease {
            ptr: ptr as usize,
            watch,
            owner_apt,
        });
        if current_apartment_id() != Some(owner_apt) {
            return Err(CO_E_NOTINITIALIZED);
        }
        let _ = guard.watch.target(2)?;
        let _ = guard.watch.target(4)?;
        let _ = guard.watch.target(5)?;
        let _ = guard.watch.target(9)?;
        if agile {
            return Ok(Self::Agile(guard));
        }
        let mut bound = crate::thread::defer_lock(&BOUND_STREAMS);
        if current_apartment_id() != Some(owner_apt) {
            return Err(CO_E_NOTINITIALIZED);
        }
        if bound.len() >= MAX_LIVE_REMOTE_STREAMS {
            return Err(E_OUTOFMEMORY);
        }
        let lease = Self::Bound(owner_apt, Arc::downgrade(&guard));
        bound.push(guard);
        Ok(lease)
    }

    unsafe fn begin_get_event(&self, cb_ptr: *mut c_void) -> HRESULT {
        let source = match self.lease() {
            Ok(source) => source,
            Err(hr) => return hr,
        };
        let Ok(target) = source.watch.target(4) else {
            return E_POINTER;
        };
        crate::call_guest8(target, source.ptr as u64, cb_ptr as u64, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    unsafe fn end_get_event(
        &self,
        p_result: *mut c_void,
    ) -> Result<(*mut c_void, HRESULT), HRESULT> {
        let source = self.lease()?;
        let target = source.watch.target(5)?;
        let mut raw_ev: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            target,
            source.ptr as u64,
            p_result as u64,
            (&mut raw_ev as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        Ok((raw_ev, hr))
    }

    unsafe fn request_sample(&self, p_token: *mut c_void) -> HRESULT {
        let source = match self.lease() {
            Ok(source) => source,
            Err(hr) => return hr,
        };
        let Ok(target) = source.watch.target(9) else {
            return E_POINTER;
        };
        crate::call_guest8(target, source.ptr as u64, p_token as u64, 0, 0, 0, 0, 0, 0) as HRESULT
    }
}

impl Drop for SafeStreamRef {
    fn drop(&mut self) {
        let Self::Bound(_, source) = self else { return };
        let current = current_apartment_id();
        let removed = {
            let mut bound = crate::thread::defer_lock(&BOUND_STREAMS);
            bound.iter().position(|s| Some(s.owner_apt) == current && Arc::as_ptr(s) == source.as_ptr())
                .map(|index| bound.swap_remove(index))
        };
        drop(removed);
    }
}

impl Drop for StreamLease {
    fn drop(&mut self) {
        unsafe {
            if let Ok(rel_fn) = self.watch.target(2) {
                let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Owned reference to an `IMFMediaEvent*` guarded by `MethodWatch` on `[1, 2, 33]`.
struct SafeEventRef {
    ptr: *mut c_void,
    watch: Option<MethodWatch<3>>,
}

unsafe impl Send for SafeEventRef {}
unsafe impl Sync for SafeEventRef {}

impl SafeEventRef {
    unsafe fn adopt_owned(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if overlaps_own_com_header(ptr as usize, size_of::<usize>()) {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [1, 2, 33])?;
        let _ = watch.target(1)?;
        let _ = watch.target(2)?;
        let _ = watch.target(33)?;
        Ok(Self {
            ptr,
            watch: Some(watch),
        })
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        let watch = self.watch.as_ref().ok_or(E_POINTER)?;
        let _ = watch.target(1)?;
        let _ = watch.target(2)?;
        let _ = watch.target(33)?;
        Ok(())
    }

    unsafe fn get_type(&self) -> Result<u32, HRESULT> {
        let watch = self.watch.as_ref().ok_or(E_POINTER)?;
        let get_type_fn = watch.target(33)?;
        let mut met: u32 = 0;
        let hr = crate::call_guest8(
            get_type_fn,
            self.ptr as u64,
            (&mut met as *mut u32) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(met)
        }
    }

    fn into_transferred(mut self) {
        self.watch = None;
    }
}

impl Drop for SafeEventRef {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            unsafe {
                if let Ok(rel_fn) = watch.target(2) {
                    let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

/// Temporary `IMFSequencerRemoteStreamCallback*` obtained from GIT inside `OnStreamEvent`.
struct ScopedGitCallbackRef {
    ptr: *mut c_void,
    watch: MethodWatch<2>,
}

impl ScopedGitCallbackRef {
    unsafe fn adopt_owned(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if overlaps_own_com_header(ptr as usize, size_of::<usize>()) {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [2, 3])?;
        let _ = watch.target(2)?;
        let _ = watch.target(3)?;
        Ok(Self { ptr, watch })
    }

    unsafe fn translate_event(&self, ev_ptr: *mut c_void) -> Result<(HRESULT, u32, *mut c_void), HRESULT> {
        let translate_fn = self.watch.target(3)?;
        let mut status: u32 = 0;
        let mut out_ev: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            translate_fn,
            self.ptr as u64,
            ev_ptr as u64,
            (&mut status as *mut u32) as u64,
            (&mut out_ev as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        Ok((hr, status, out_ev))
    }
}

impl Drop for ScopedGitCallbackRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(rel_fn) = self.watch.target(2) {
                let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Owned guest `IUnknown*` guarded by `MethodWatch<2>`; also serves as `StateLease` for
/// `BeginGetEvent`'s `punkState`.
struct SafeUnknownRef {
    ptr: *mut c_void,
    watch: Option<MethodWatch<2>>,
}

unsafe impl Send for SafeUnknownRef {}
unsafe impl Sync for SafeUnknownRef {}

impl SafeUnknownRef {
    unsafe fn retain_with_watch(ptr: *mut c_void, watch: MethodWatch<2>) -> Result<Self, HRESULT> {
        let add_ref_fn = watch.target(1)?;
        let _ = watch.target(2)?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self {
            ptr,
            watch: Some(watch),
        };
        guard.validate()?;
        Ok(guard)
    }

    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if overlaps_own_com_header(ptr as usize, size_of::<usize>()) {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [1, 2])?;
        Self::retain_with_watch(ptr, watch)
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        let watch = self.watch.as_ref().ok_or(E_POINTER)?;
        let _ = watch.target(1)?;
        let _ = watch.target(2)?;
        Ok(())
    }
}

impl Drop for SafeUnknownRef {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            unsafe {
                if let Ok(rel_fn) = watch.target(2) {
                    let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

impl StateLease for SafeUnknownRef {
    fn as_unknown(&self) -> *mut c_void {
        if unsafe { self.validate() }.is_ok() {
            self.ptr
        } else {
            null_mut()
        }
    }

    unsafe fn copy_to(&self, out: *mut *mut c_void) -> HRESULT {
        let Some(span) = OutputSpan::capture(out as usize, size_of::<usize>(), writable_guest_span)
        else {
            return E_POINTER;
        };
        let Some(watch) = self.watch.as_ref() else {
            return E_POINTER;
        };
        let Ok(add_ref_fn) = watch.target(1) else {
            return E_POINTER;
        };
        if watch.target(2).is_err() {
            return E_POINTER;
        }
        if crate::call_guest8(add_ref_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return E_POINTER;
        }
        if self.validate().is_err() || !span.publish(None, || out.write_unaligned(self.ptr)) {
            if let Ok(rel_fn) = watch.target(2) {
                let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            return E_POINTER;
        }
        S_OK
    }
}

enum CallbackWatch {
    WithParams(MethodWatch<4>),
    WithoutParams(MethodWatch<3>),
}

impl CallbackWatch {
    unsafe fn capture(ptr: *mut c_void) -> Result<Self, HRESULT> {
        match MethodWatch::capture(ptr, [1, 2, 3, 4]) {
            Ok(w) => Ok(Self::WithParams(w)),
            Err(E_NOTIMPL) => Ok(Self::WithoutParams(MethodWatch::capture(ptr, [1, 2, 4])?)),
            Err(hr) => Err(hr),
        }
    }

    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        match self {
            Self::WithParams(w) => w.target(slot),
            Self::WithoutParams(w) => w.target(slot),
        }
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        match self {
            Self::WithParams(w) => {
                let _ = w.target(1)?;
                let _ = w.target(2)?;
                let _ = w.target(3)?;
                let _ = w.target(4)?;
                Ok(())
            }
            Self::WithoutParams(w) => {
                let _ = w.target(1)?;
                let _ = w.target(2)?;
                let _ = w.target(4)?;
                Ok(())
            }
        }
    }
}

/// Owned guest `IMFAsyncCallback*` retained across `BeginGetEvent` preparation.
struct SafeAsyncCallbackRef {
    ptr: *mut c_void,
    watch: Option<CallbackWatch>,
}

unsafe impl Send for SafeAsyncCallbackRef {}
unsafe impl Sync for SafeAsyncCallbackRef {}

impl SafeAsyncCallbackRef {
    unsafe fn retain_with_watch(ptr: *mut c_void, watch: CallbackWatch) -> Result<Self, HRESULT> {
        let add_ref_fn = watch.target(1)?;
        watch.validate()?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self {
            ptr,
            watch: Some(watch),
        };
        guard.validate()?;
        Ok(guard)
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    unsafe fn validate(&self) -> Result<(), HRESULT> {
        self.watch.as_ref().ok_or(E_POINTER)?.validate()
    }
}

impl Drop for SafeAsyncCallbackRef {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            unsafe {
                if let Ok(rel_fn) = watch.target(2) {
                    let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

// ============================================================================
// Private Async Result Payload & Remote Stream State Machine
// ============================================================================

/// Stored inside `IMFAsyncResult`'s private extension so `EndGetEvent` verifies stream ownership
/// and retrieves the `MethodWatch`-guarded `SafeEventRef` without calling raw guest `GetObject`.
struct DeliveredEventExt {
    stream_id: u64,
    status: AtomicI32,
    event: Mutex<Option<SafeEventRef>>,
}

impl DeliveredEventExt {
    fn new(stream_id: u64) -> Self {
        Self {
            stream_id,
            status: AtomicI32::new(S_OK),
            event: Mutex::new(None),
        }
    }

    fn set_event(&self, ev: SafeEventRef) {
        let old = {
            let mut slot = self.event.lock().unwrap_or_else(|e| e.into_inner());
            slot.replace(ev)
        };
        drop(old);
    }

    fn take_event(&self) -> Option<SafeEventRef> {
        self.event.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set_status(&self, hr: HRESULT) {
        self.status.store(hr, Ordering::Release);
    }

    fn status(&self) -> HRESULT {
        self.status.load(Ordering::Acquire)
    }
}

impl Drop for DeliveredEventExt {
    fn drop(&mut self) {
        let ev = self.event.get_mut().unwrap_or_else(|e| e.into_inner()).take();
        drop(ev);
    }
}

struct WaitingSub {
    result: ComPtr,
    result_addr: usize,
    ext: Arc<DeliveredEventExt>,
    // Keep caller callback/state guards alive until dispatch completes.
    _cb_guard: SafeAsyncCallbackRef,
    _state_guard: Option<Arc<SafeUnknownRef>>,
}

enum AsyncSub {
    Waiting(WaitingSub),
    Dispatched(usize),
}

struct RemoteStreamInner {
    shutdown: bool,
    stream: Option<Arc<SafeStreamRef>>,
    git_cookie: Option<u32>,
    pending_revoke_cookie: Option<u32>,
    events: VecDeque<SafeEventRef>,
    async_sub: Option<AsyncSub>,
    sync_waiters: usize,
    pump_in_flight: bool,
    pump_paused: bool,
    pump_stopped: bool,
    pump_generation: u64,
    arming_thread: Option<ThreadId>,
    sync_rearm_requested: bool,
    in_flight_requests: usize,
    pending_sample_requests: VecDeque<u64>,
    next_request: u64,
}

struct RemoteStreamState {
    stream_id: u64,
    inner: Mutex<RemoteStreamInner>,
    cv: Condvar,
}

impl Drop for RemoteStreamState {
    fn drop(&mut self) {
        // Exclusive `&mut self`: no mutex lock is held while releasing guest COM refs or GIT.
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        inner.shutdown = true;
        inner.pump_stopped = true;
        inner.pump_paused = false;
        inner.pending_sample_requests.clear();
        let stream = inner.stream.take();
        let cookie = inner.git_cookie.take();
        let pending_cookie = inner.pending_revoke_cookie.take();
        let events = std::mem::take(&mut inner.events);
        let sub = inner.async_sub.take();

        drop(sub);
        drop(events);
        if let Some(c) = cookie {
            unsafe {
                let _ = git_revoke_callback(c);
            }
        }
        if let Some(c) = pending_cookie {
            unsafe {
                let _ = git_revoke_callback(c);
            }
        }
        drop(stream);
    }
}

struct PumpCallbackState {
    stream: Weak<RemoteStreamState>,
    generation: u64,
    consumed: AtomicBool,
}

/// Decrements `in_flight_requests` on drop even if an early return occurs.
struct RequestInFlightGuard {
    state: Arc<RemoteStreamState>,
}

impl Drop for RequestInFlightGuard {
    fn drop(&mut self) {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight_requests = inner.in_flight_requests.saturating_sub(1);
    }
}

// ============================================================================
// Core Event Queue Delivery, Source Pumping & Shutdown Helpers
// ============================================================================

/// Delivers `ev` to a waiting async subscriber, a blocked sync waiter, or the bounded queue.
/// Never calls guest code under `state.inner`.
unsafe fn deliver_event(state: &Arc<RemoteStreamState>, ev: SafeEventRef) -> Result<(), HRESULT> {
    let dispatch = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            drop(inner);
            drop(ev);
            return Err(MF_E_SHUTDOWN);
        }
        if matches!(inner.async_sub, Some(AsyncSub::Waiting(_))) {
            let Some(AsyncSub::Waiting(sub)) = inner.async_sub.take() else {
                unreachable!();
            };
            inner.async_sub = Some(AsyncSub::Dispatched(sub.result_addr));
            Some(sub)
        } else {
            if inner.events.len() >= MAX_QUEUED_EVENTS {
                drop(inner);
                drop(ev);
                return Err(E_OUTOFMEMORY);
            }
            inner.events.push_back(ev);
            state.cv.notify_one();
            return Ok(());
        }
    };

    if let Some(sub) = dispatch {
        sub.ext.set_event(ev);
        let hr = MFInvokeCallback(sub.result.as_ptr());
        if hr < 0 {
            let reclaimed = sub.ext.take_event();
            let mut drop_sub = None;
            {
                let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(inner.async_sub, Some(AsyncSub::Dispatched(ar)) if ar == sub.result_addr)
                {
                    if inner.shutdown {
                        inner.async_sub = None;
                        drop_sub = Some(sub);
                    } else {
                        inner.async_sub = Some(AsyncSub::Waiting(sub));
                    }
                } else {
                    drop_sub = Some(sub);
                }
            }
            drop(drop_sub);
            drop(reclaimed);
            return Err(hr);
        }
        // `MFInvokeCallback` retained `sub.result`; drop our waiting wrapper outside the lock.
        drop(sub);
    }
    Ok(())
}

/// Arms `pStream->BeginGetEvent` iteratively with bounded synchronous burst steps and
/// backpressure when the internal queue reaches `MAX_QUEUED_EVENTS`.
unsafe fn arm_source_pump(state: &Arc<RemoteStreamState>) -> Result<(), HRESULT> {
    let tid = std::thread::current().id();
    let mut sync_steps: usize = 0;

    loop {
        let (stream, gen) = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown || inner.pump_stopped {
                return Ok(());
            }
            if inner.events.len() >= MAX_QUEUED_EVENTS {
                inner.pump_paused = true;
                return Ok(());
            }
            if inner.pump_in_flight || inner.arming_thread.is_some() {
                return Ok(());
            }
            let Some(stream) = inner.stream.as_ref().map(Arc::clone) else {
                inner.pump_stopped = true;
                return Ok(());
            };
            inner.pump_paused = false;
            inner.pump_in_flight = true;
            inner.pump_generation = inner.pump_generation.wrapping_add(1);
            inner.arming_thread = Some(tid);
            inner.sync_rearm_requested = false;
            (stream, inner.pump_generation)
        };

        // Verify apartment affinity before allocating a pump callback or calling guest code.
        if let Err(hr) = stream.lease() {
            {
                let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.pump_generation == gen {
                    inner.pump_in_flight = false;
                }
                if inner.arming_thread == Some(tid) {
                    inner.arming_thread = None;
                }
                inner.pump_paused = true;
            }
            drop(stream);
            return Err(hr);
        }

        let cb_state = Arc::new(PumpCallbackState {
            stream: Arc::downgrade(state),
            generation: gen,
            consumed: AtomicBool::new(false),
        });
        let cb_ptr = match LIVE_PUMP_CALLBACKS.alloc(pump_callback_vtable(), Arc::clone(&cb_state)) {
            Ok(p) => p,
            Err(hr) => {
                {
                    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.pump_generation == gen {
                        inner.pump_in_flight = false;
                    }
                    if inner.arming_thread == Some(tid) {
                        inner.arming_thread = None;
                    }
                    inner.pump_paused = true;
                }
                drop(stream);
                return Err(hr);
            }
        };

        // Guest call runs with ZERO locks held.
        let hr = stream.begin_get_event(cb_ptr);

        // Release our local creation ref on the one-shot callback; only `pStream` retains it if async.
        LIVE_PUMP_CALLBACKS.release_pinned(cb_ptr, &cb_state);
        drop(stream);

        let rearm = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.arming_thread == Some(tid) {
                inner.arming_thread = None;
            }
            let requested = inner.sync_rearm_requested;
            inner.sync_rearm_requested = false;
            if hr < 0 {
                if inner.pump_generation == gen {
                    inner.pump_in_flight = false;
                }
                inner.pump_stopped = true;
                return Err(hr);
            }
            requested && !inner.shutdown && !inner.pump_stopped
        };

        if !rearm {
            return Ok(());
        }
        sync_steps += 1;
        if sync_steps >= MAX_SYNC_PUMP_STEPS {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.shutdown && !inner.pump_stopped && !inner.pump_in_flight {
                inner.pump_paused = true;
            }
            return Ok(());
        }
    }
}

/// Resumes a backpressure-paused pump after the consumer drains an event, if the current thread
/// is allowed to call the underlying source stream.
unsafe fn resume_pump_if_paused(state: &Arc<RemoteStreamState>) {
    let should_resume = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        !inner.shutdown
            && !inner.pump_stopped
            && inner.pump_paused
            && !inner.pump_in_flight
            && inner.arming_thread.is_none()
            && inner.events.len() < MAX_QUEUED_EVENTS
    };
    if should_resume {
        let _ = arm_source_pump(state);
    }
}

/// Verified mirror of `CSeqSourceRemoteStream::OnStreamEvent` (`mfcore.dll` `0x22c6b0`),
/// executing all guest COM calls without holding `state.inner`.
unsafe fn on_stream_event(
    state: &Arc<RemoteStreamState>,
    gen: u64,
    p_async_result: *mut c_void,
) {
    // Reject null or unreadable `pAsyncResult` before touching the source stream.
    if p_async_result.is_null()
        || InputWatch::capture(p_async_result as usize, size_of::<usize>()).is_err()
    {
        stop_pump_on_error(state, gen);
        return;
    }

    let stream = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown || inner.pump_stopped || !inner.pump_in_flight || inner.pump_generation != gen
        {
            return;
        }
        match inner.stream.as_ref() {
            Some(s) => Arc::clone(s),
            None => return,
        }
    };

    // 1. Call `pStream->EndGetEvent(pAsyncResult, &raw_ev)` outside any lock.
    let (raw_ev, end_hr) = match stream.end_get_event(p_async_result) {
        Ok(pair) => pair,
        Err(_) => {
            drop(stream);
            stop_pump_on_error(state, gen);
            return;
        }
    };
    drop(stream);

    if end_hr < 0 || raw_ev.is_null() {
        if !raw_ev.is_null() {
            if let Ok(rel) = MethodWatch::capture(raw_ev, [2]).and_then(|w| w.target(2)) {
                let _ = crate::call_guest8(rel, raw_ev as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
        stop_pump_on_error(state, gen);
        return;
    }

    let ev = match SafeEventRef::adopt_owned(raw_ev) {
        Ok(e) => e,
        Err(_) => {
            stop_pump_on_error(state, gen);
            return;
        }
    };

    // 2. Call `ev->GetType(&met)` (slot 33) outside any lock.
    let met = match ev.get_type() {
        Ok(m) => m,
        Err(_) => {
            drop(ev);
            stop_pump_on_error(state, gen);
            return;
        }
    };

    // Account for sample / terminal stream events against bounded `RequestSample` credits.
    {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown || inner.pump_stopped {
            drop(inner);
            drop(ev);
            return;
        }
        if met == ME_MEDIA_SAMPLE || met == ME_STREAM_TICK {
            inner.pending_sample_requests.pop_front();
        } else if met == ME_END_OF_STREAM
            || met == ME_STREAM_STOPPED
            || met == ME_STREAM_PAUSED
            || met == ME_ERROR
        {
            inner.pending_sample_requests.clear();
        }
    }

    // 3. Retail `0x22c816`: `ME_MEDIA_SAMPLE` (213) bypasses `TranslateEvent` completely.
    if met == ME_MEDIA_SAMPLE {
        if deliver_event(state, ev).is_err() {
            stop_pump_on_error(state, gen);
            return;
        }
    } else {
        // Non-sample event: resolve callback through GIT and invoke `TranslateEvent` (slot 3).
        let cookie = {
            let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.shutdown || inner.pump_stopped {
                drop(inner);
                drop(ev);
                return;
            }
            inner.git_cookie
        };
        let Some(cookie) = cookie else {
            drop(ev);
            stop_pump_on_error(state, gen);
            return;
        };

        let cb = match git_get_callback(cookie) {
            Ok(c) => c,
            Err(_) => {
                drop(ev);
                stop_pump_on_error(state, gen);
                return;
            }
        };

        let (translate_hr, status, raw_out_ev) = match cb.translate_event(ev.as_ptr()) {
            Ok(res) => res,
            Err(_) => {
                drop(cb);
                drop(ev);
                stop_pump_on_error(state, gen);
                return;
            }
        };

        // Adopt any returned translated event immediately so it is never leaked on error/drop.
        let out_ev = if raw_out_ev.is_null() {
            None
        } else {
            match SafeEventRef::adopt_owned(raw_out_ev) {
                Ok(e) => Some(e),
                Err(_) => {
                    drop(cb);
                    drop(ev);
                    stop_pump_on_error(state, gen);
                    return;
                }
            }
        };

        // Release callback reference before queuing or re-arming (matches retail `0x22c980`).
        drop(cb);

        if translate_hr < 0 {
            drop(out_ev);
            drop(ev);
            stop_pump_on_error(state, gen);
            return;
        }

        // Verified retail `0x22c954..0x22c973`:
        // - status == 3 -> queue translated `out_ev`
        // - status == 1 -> queue original `ev`
        // - any other status (e.g. 2 = drop) -> queue nothing, still re-arm
        if status == TRANSLATE_STATUS_TRANSLATED {
            drop(ev);
            let Some(translated) = out_ev else {
                // Callback claimed status 3 (translated) without returning an event.
                stop_pump_on_error(state, gen);
                return;
            };
            if deliver_event(state, translated).is_err() {
                stop_pump_on_error(state, gen);
                return;
            }
        } else if status == TRANSLATE_STATUS_ORIGINAL {
            drop(out_ev);
            if ev.validate().is_err() {
                drop(ev);
                stop_pump_on_error(state, gen);
                return;
            }
            if deliver_event(state, ev).is_err() {
                stop_pump_on_error(state, gen);
                return;
            }
        } else {
            // Suppress/drop event cleanly without queueing; continue pumping.
            drop(out_ev);
            drop(ev);
        }
    }

    // 4. Re-arm `pStream->BeginGetEvent`, cooperating with `arm_source_pump` to avoid recursion
    //    or overlapping `BeginGetEvent` calls while `arm_source_pump` is still on stack.
    let rearm_now = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.pump_generation != gen {
            return;
        }
        inner.pump_in_flight = false;
        if inner.shutdown || inner.pump_stopped {
            return;
        }
        if inner.events.len() >= MAX_QUEUED_EVENTS {
            inner.pump_paused = true;
            return;
        }
        if inner.arming_thread.is_some() {
            // Let the active `arm_source_pump` loop perform the next `BeginGetEvent` iteratively.
            inner.sync_rearm_requested = true;
            false
        } else {
            true
        }
    };

    if rearm_now {
        let _ = arm_source_pump(state);
    }
}

fn stop_pump_on_error(state: &Arc<RemoteStreamState>, gen: u64) {
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.pump_generation == gen {
        inner.pump_in_flight = false;
    }
    inner.pump_stopped = true;
    inner.sync_rearm_requested = false;
}

/// Shuts down the remote stream, revoking GIT registration, failing waiting subscribers with
/// `MF_E_SHUTDOWN`, and releasing the source stream and queued events strictly outside any lock.
unsafe fn shutdown_state(state: &Arc<RemoteStreamState>) {
    let (stream, cookie, pending_cookie, events, waiting_sub) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.shutdown = true;
        inner.pump_stopped = true;
        inner.pump_paused = false;
        inner.sync_rearm_requested = false;
        inner.pending_sample_requests.clear();

        let stream = inner.stream.take();
        let cookie = inner.git_cookie.take();
        let pending_cookie = inner.pending_revoke_cookie.take();
        let events = std::mem::take(&mut inner.events);

        let waiting_sub = if matches!(inner.async_sub, Some(AsyncSub::Waiting(_))) {
            let Some(AsyncSub::Waiting(sub)) = inner.async_sub.take() else {
                unreachable!();
            };
            inner.async_sub = Some(AsyncSub::Dispatched(sub.result_addr));
            Some(sub)
        } else {
            None
        };

        state.cv.notify_all();
        (stream, cookie, pending_cookie, events, waiting_sub)
    };

    // Complete any waiting `BeginGetEvent` subscriber with `MF_E_SHUTDOWN` outside the lock.
    if let Some(sub) = waiting_sub {
        sub.ext.set_status(MF_E_SHUTDOWN);
        // IMFAsyncResult::SetStatus (slot 5)
        let _ = com_call_slot(sub.result.as_ptr(), 5, MF_E_SHUTDOWN as u32 as u64, 0, 0);
        let _ = MFInvokeCallback(sub.result.as_ptr());
        drop(sub);
    }

    // Release queued events outside the lock.
    drop(events);

    // Revoke GIT callback outside the lock; if invoked from a wrong apartment for a non-agile
    // STA callback, preserve the cookie so the owning apartment can revoke it on a later Shutdown/Drop.
    for maybe_cookie in [cookie, pending_cookie] {
        if let Some(c) = maybe_cookie {
            let hr = git_revoke_callback(c);
            if hr == RPC_E_WRONG_THREAD {
                let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.pending_revoke_cookie.is_none() {
                    inner.pending_revoke_cookie = Some(c);
                }
            }
        }
    }

    // Release source stream outside the lock.
    drop(stream);
}

// ============================================================================
// Internal OnStreamEventAsyncCallback COM Implementation (5 slots)
// ============================================================================

unsafe extern "win64" fn pump_cb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_PUMP_CALLBACKS.query_interface(
        this,
        riid,
        ppv,
        &[IID_IMFAsyncCallback],
        writable_guest_out_ptr,
    )
}

unsafe extern "win64" fn pump_cb_add_ref(this: *mut c_void) -> u32 {
    LIVE_PUMP_CALLBACKS.add_ref(this)
}

unsafe extern "win64" fn pump_cb_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_PUMP_CALLBACKS.release(this);
    drop(dropped);
    refs
}

/// Retail `0xc3390`: writes `*pdwFlags = 0`, `*pdwQueue = MFASYNC_CALLBACK_QUEUE_RT (2)`.
unsafe extern "win64" fn pump_cb_get_parameters(
    this: *mut c_void,
    pdw_flags: *mut u32,
    pdw_queue: *mut u32,
) -> HRESULT {
    if LIVE_PUMP_CALLBACKS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    let Some(flags_span) =
        OutputSpan::capture(pdw_flags as usize, size_of::<u32>(), writable_guest_span)
    else {
        return E_POINTER;
    };
    let Some(queue_span) =
        OutputSpan::capture(pdw_queue as usize, size_of::<u32>(), writable_guest_span)
    else {
        return E_POINTER;
    };
    if !flags_span.publish(Some(&queue_span), || {
        pdw_flags.write_unaligned(0);
        pdw_queue.write_unaligned(MFASYNC_CALLBACK_QUEUE_RT);
    }) {
        return E_POINTER;
    }
    S_OK
}

/// Retail `0x22c690`: invokes `OnStreamEvent` and returns `S_OK`.
unsafe extern "win64" fn pump_cb_invoke(this: *mut c_void, p_async_result: *mut c_void) -> HRESULT {
    let Some(cb_state) = LIVE_PUMP_CALLBACKS.pin(this) else {
        return E_INVALIDARG;
    };
    // Enforce one-shot delivery so a buggy/malicious source cannot replay the callback.
    if cb_state.consumed.swap(true, Ordering::AcqRel) {
        return S_OK;
    }
    if let Some(stream_state) = cb_state.stream.upgrade() {
        on_stream_event(&stream_state, cb_state.generation, p_async_result);
    }
    S_OK
}

fn pump_callback_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pump_cb_qi as *const () as usize,
            pump_cb_add_ref as *const () as usize,
            pump_cb_release as *const () as usize,
            pump_cb_get_parameters as *const () as usize,
            pump_cb_invoke as *const () as usize,
        ]
    })
}

// ============================================================================
// CSeqSourceRemoteStream — IMFMediaStream (Slot 0, 10 methods)
// ============================================================================

unsafe extern "win64" fn remote_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_REMOTE_STREAMS.query_interface(this, IFACE_STREAM, riid, ppv)
}

unsafe extern "win64" fn remote_add_ref(this: *mut c_void) -> u32 {
    LIVE_REMOTE_STREAMS.add_ref(this, IFACE_STREAM)
}

unsafe extern "win64" fn remote_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_REMOTE_STREAMS.release(this, IFACE_STREAM);
    drop(dropped);
    refs
}

/// `IMFMediaEventGenerator::GetEvent` (slot 3, retail `0x22c350` -> `0x2f4650`).
unsafe extern "win64" fn remote_get_event(
    this: *mut c_void,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_INVALIDARG;
    }
    let Some(out_span) =
        OutputSpan::capture(pp_event as usize, size_of::<*mut c_void>(), writable_guest_span)
    else {
        return E_POINTER;
    };
    if !out_span.publish(None, || pp_event.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM) else {
        return E_INVALIDARG;
    };
    if (dw_flags & !MF_EVENT_FLAG_NO_WAIT) != 0 {
        return E_INVALIDARG;
    }

    let ev = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            return MF_E_SHUTDOWN;
        }
        if inner.async_sub.is_some() || inner.sync_waiters > 0 {
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        if let Some(ev) = inner.events.pop_front() {
            ev
        } else if (dw_flags & MF_EVENT_FLAG_NO_WAIT) != 0 {
            return MF_E_NO_EVENTS_AVAILABLE;
        } else {
            inner.sync_waiters += 1;
            let waited = loop {
                if inner.shutdown {
                    break Err(MF_E_SHUTDOWN);
                }
                if let Some(ev) = inner.events.pop_front() {
                    break Ok(ev);
                }
                inner = state.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
            };
            inner.sync_waiters -= 1;
            match waited {
                Ok(ev) => ev,
                Err(hr) => return hr,
            }
        }
    };

    // Resume backpressure-paused pump now that a queue slot opened.
    resume_pump_if_paused(&state);

    if ev.validate().is_err() {
        drop(ev);
        return E_POINTER;
    }
    let ev_ptr = ev.as_ptr();
    if !out_span.publish(None, || pp_event.write_unaligned(ev_ptr)) {
        drop(ev);
        return E_POINTER;
    }
    ev.into_transferred();
    S_OK
}

/// `IMFMediaEventGenerator::BeginGetEvent` (slot 4, retail `0x22c090`).
unsafe extern "win64" fn remote_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM) else {
        return E_INVALIDARG;
    };
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            return MF_E_SHUTDOWN;
        }
    }
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    if overlaps_own_com_header(p_callback as usize, size_of::<usize>()) {
        return E_INVALIDARG;
    }
    if !punk_state.is_null() && overlaps_own_com_header(punk_state as usize, size_of::<usize>()) {
        return E_INVALIDARG;
    }

    // Capture both MethodWatches before calling either AddRef so one cannot tamper/free the other.
    let cb_watch = match CallbackWatch::capture(p_callback) {
        Ok(w) => w,
        Err(hr) => return hr,
    };
    let state_watch = if punk_state.is_null() {
        None
    } else {
        match MethodWatch::capture(punk_state, [1, 2]) {
            Ok(w) => Some(w),
            Err(hr) => return hr,
        }
    };

    // Fast-check subscription status before calling guest AddRef.
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            return MF_E_SHUTDOWN;
        }
        if inner.async_sub.is_some() || inner.sync_waiters > 0 {
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
    }

    // Retain caller callback & optional state outside any lock.
    let cb_guard = match SafeAsyncCallbackRef::retain_with_watch(p_callback, cb_watch) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let state_guard = if let Some(sw) = state_watch {
        match SafeUnknownRef::retain_with_watch(punk_state, sw) {
            Ok(g) => Some(Arc::new(g)),
            Err(hr) => {
                drop(cb_guard);
                return hr;
            }
        }
    } else {
        None
    };

    if cb_guard.validate().is_err() || state_guard.as_ref().is_some_and(|s| s.validate().is_err()) {
        drop(state_guard);
        drop(cb_guard);
        return E_POINTER;
    }

    // Build leased `IMFAsyncResult` with private `DeliveredEventExt` outside any lock.
    let lease = state_guard
        .as_ref()
        .map(|s| Arc::clone(s) as Arc<dyn StateLease>);
    let mut raw_res: *mut c_void = null_mut();
    let hr = create_leased_result(null_mut(), cb_guard.as_ptr(), lease, &mut raw_res);
    if hr < 0 {
        drop(state_guard);
        drop(cb_guard);
        return hr;
    }
    let Some(result) = ComPtr::from_raw(raw_res) else {
        drop(state_guard);
        drop(cb_guard);
        return E_UNEXPECTED;
    };
    let ext = Arc::new(DeliveredEventExt::new(state.stream_id));
    let Some(ext_cell) = async_extension(result.as_ptr()) else {
        drop(result);
        drop(state_guard);
        drop(cb_guard);
        return E_UNEXPECTED;
    };
    if ext_cell.set(Box::new(Arc::clone(&ext))).is_err() {
        drop(result);
        drop(state_guard);
        drop(cb_guard);
        return E_UNEXPECTED;
    }

    let result_addr = result.as_ptr() as usize;
    let ev = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            drop(inner);
            drop(result);
            drop(state_guard);
            drop(cb_guard);
            return MF_E_SHUTDOWN;
        }
        if inner.async_sub.is_some() || inner.sync_waiters > 0 {
            drop(inner);
            drop(result);
            drop(state_guard);
            drop(cb_guard);
            return MF_E_MULTIPLE_SUBSCRIBERS;
        }
        if let Some(ev) = inner.events.pop_front() {
            inner.async_sub = Some(AsyncSub::Dispatched(result_addr));
            ev
        } else {
            inner.async_sub = Some(AsyncSub::Waiting(WaitingSub {
                result,
                result_addr,
                ext,
                _cb_guard: cb_guard,
                _state_guard: state_guard,
            }));
            return S_OK;
        }
    };

    resume_pump_if_paused(&state);
    ext.set_event(ev);
    let dispatch_hr = MFInvokeCallback(result.as_ptr());
    if dispatch_hr < 0 {
        let reclaimed = ext.take_event();
        let mut drop_ev = None;
        {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(inner.async_sub, Some(AsyncSub::Dispatched(ar)) if ar == result_addr) {
                inner.async_sub = None;
            }
            if let Some(ev_back) = reclaimed {
                if !inner.shutdown && inner.events.len() < MAX_QUEUED_EVENTS {
                    inner.events.push_front(ev_back);
                } else {
                    drop_ev = Some(ev_back);
                }
            }
        }
        drop(drop_ev);
        drop(result);
        drop(state_guard);
        drop(cb_guard);
        return dispatch_hr;
    }
    drop(result);
    drop(state_guard);
    drop(cb_guard);
    S_OK
}

/// `IMFMediaEventGenerator::EndGetEvent` (slot 5, retail `0x22c270`).
unsafe extern "win64" fn remote_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM) else {
        return E_INVALIDARG;
    };
    if p_result.is_null() || pp_event.is_null() {
        return E_INVALIDARG;
    }
    let Some(out_span) =
        OutputSpan::capture(pp_event as usize, size_of::<*mut c_void>(), writable_guest_span)
    else {
        return E_POINTER;
    };
    if !out_span.publish(None, || pp_event.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    // Verify `p_result` is a genuine `IMFAsyncResult` carrying our private `DeliveredEventExt`.
    let ext = match async_extension(p_result)
        .and_then(|cell| cell.get())
        .and_then(|boxed| boxed.downcast_ref::<Arc<DeliveredEventExt>>())
    {
        Some(ext) if ext.stream_id == state.stream_id => Arc::clone(ext),
        _ => {
            let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            return if inner.shutdown {
                MF_E_SHUTDOWN
            } else {
                E_INVALIDARG
            };
        }
    };

    let result_addr = p_result as usize;
    {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(inner.async_sub, Some(AsyncSub::Dispatched(ar)) if ar == result_addr) {
            inner.async_sub = None;
            if inner.shutdown {
                return MF_E_SHUTDOWN;
            }
        } else if inner.shutdown {
            return MF_E_SHUTDOWN;
        } else {
            return E_INVALIDARG;
        }
    }

    let status_hr = ext.status();
    if status_hr < 0 {
        return status_hr;
    }
    let Some(ev) = ext.take_event() else {
        return E_INVALIDARG;
    };
    if ev.validate().is_err() {
        drop(ev);
        return E_POINTER;
    }
    let ev_ptr = ev.as_ptr();
    if !out_span.publish(None, || pp_event.write_unaligned(ev_ptr)) {
        drop(ev);
        return E_POINTER;
    }
    ev.into_transferred();
    S_OK
}

/// `IMFMediaEventGenerator::QueueEvent` (slot 6, retail `0x22caa0`).
unsafe extern "win64" fn remote_queue_event(
    this: *mut c_void,
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM) else {
        return E_INVALIDARG;
    };
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            return MF_E_SHUTDOWN;
        }
    }
    let ext_guid = match read_guest_guid(guid_extended_type) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let mut local_pv = [0u8; PROPVARIANT_SIZE];
    let pv_ptr = if pv_value.is_null() {
        null()
    } else {
        let Ok(pv_watch) = InputWatch::capture(pv_value as usize, PROPVARIANT_SIZE) else {
            return E_POINTER;
        };
        if !pv_watch.live() {
            return E_POINTER;
        }
        copy_nonoverlapping(pv_value, local_pv.as_mut_ptr(), PROPVARIANT_SIZE);
        let vt = u16::from_le_bytes([local_pv[0], local_pv[1]]);
        if vt == VT_UNKNOWN || vt == VT_DISPATCH {
            let p_unk = usize::from_le_bytes([
                local_pv[8],
                local_pv[9],
                local_pv[10],
                local_pv[11],
                local_pv[12],
                local_pv[13],
                local_pv[14],
                local_pv[15],
            ]) as *mut c_void;
            if !p_unk.is_null() {
                if overlaps_own_com_header(p_unk as usize, size_of::<usize>()) {
                    return E_INVALIDARG;
                }
                if MethodWatch::capture(p_unk, [1, 2]).is_err() {
                    return E_POINTER;
                }
            }
        }
        local_pv.as_ptr()
    };

    let mut raw_ev: *mut c_void = null_mut();
    let hr = MFCreateMediaEvent(met, &ext_guid, hr_status, pv_ptr, &mut raw_ev);
    if hr < 0 {
        return hr;
    }
    let ev = match SafeEventRef::adopt_owned(raw_ev) {
        Ok(e) => e,
        Err(err_hr) => return err_hr,
    };
    match deliver_event(&state, ev) {
        Ok(()) => S_OK,
        Err(err_hr) => err_hr,
    }
}

/// `IMFMediaStream::GetMediaSource` (slot 7, retail `0xc3e20` -> `E_NOTIMPL`).
unsafe extern "win64" fn remote_get_media_source(
    this: *mut c_void,
    _pp_media_source: *mut *mut c_void,
) -> HRESULT {
    if LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// `IMFMediaStream::GetStreamDescriptor` (slot 8, retail `0xc3e90` -> `E_NOTIMPL`).
unsafe extern "win64" fn remote_get_stream_descriptor(
    this: *mut c_void,
    _pp_stream_descriptor: *mut *mut c_void,
) -> HRESULT {
    if LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// `IMFMediaStream::RequestSample` (slot 9, retail `0x22cc10`).
unsafe extern "win64" fn remote_request_sample(
    this: *mut c_void,
    p_token: *mut c_void,
) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_STREAM) else {
        return E_INVALIDARG;
    };

    // Reserve before AddRef: either token method can recursively request another sample.
    {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            return MF_E_SHUTDOWN;
        }
        if inner.in_flight_requests >= MAX_IN_FLIGHT_REQUESTS {
            return MF_E_NOTACCEPTING;
        }
        inner.in_flight_requests += 1;
    }
    let _in_flight_guard = RequestInFlightGuard { state: Arc::clone(&state) };
    let token_guard = if p_token.is_null() {
        None
    } else {
        match SafeUnknownRef::retain(p_token) {
            Ok(g) => Some(g),
            Err(hr) => return hr,
        }
    };

    // Roll back only our own credit. The source can deliver a sample or
    // reset all requests and start a new one before it returns an error.
    let (stream, request) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.shutdown {
            drop(inner);
            drop(token_guard);
            return MF_E_SHUTDOWN;
        }
        let Some(stream) = inner.stream.as_ref().map(Arc::clone) else {
            drop(inner);
            drop(token_guard);
            return MF_E_END_OF_STREAM;
        };
        if inner.pending_sample_requests.len() >= MAX_PENDING_SAMPLE_REQUESTS {
            drop(inner);
            drop(token_guard);
            return MF_E_NOTACCEPTING;
        }
        let request = inner.next_request;
        inner.next_request = request.wrapping_add(1);
        inner.pending_sample_requests.push_back(request);
        (stream, request)
    };

    // Re-verify token identity before forwarding, then call guest `RequestSample` with NO lock held.
    let hr = match token_guard.as_ref() {
        Some(t) if t.validate().is_err() => E_POINTER,
        Some(t) => stream.request_sample(t.as_ptr()),
        None => stream.request_sample(null_mut()),
    };
    if hr < 0 {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.pending_sample_requests.retain(|id| *id != request);
    }
    hr
}

fn remote_stream_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            remote_qi as *const () as usize,
            remote_add_ref as *const () as usize,
            remote_release as *const () as usize,
            remote_get_event as *const () as usize,
            remote_begin_get_event as *const () as usize,
            remote_end_get_event as *const () as usize,
            remote_queue_event as *const () as usize,
            remote_get_media_source as *const () as usize,
            remote_get_stream_descriptor as *const () as usize,
            remote_request_sample as *const () as usize,
        ]
    })
}

// ============================================================================
// CSeqSourceRemoteStream — IMFShutdown (Slot 1, 5 methods)
// ============================================================================

unsafe extern "win64" fn shutdown_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_REMOTE_STREAMS.query_interface(this, IFACE_SHUTDOWN, riid, ppv)
}

unsafe extern "win64" fn shutdown_add_ref(this: *mut c_void) -> u32 {
    LIVE_REMOTE_STREAMS.add_ref(this, IFACE_SHUTDOWN)
}

unsafe extern "win64" fn shutdown_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_REMOTE_STREAMS.release(this, IFACE_SHUTDOWN);
    drop(dropped);
    refs
}

/// `IMFShutdown::Shutdown` (slot 3, retail `0x22cdf0`).
unsafe extern "win64" fn shutdown_shutdown(this: *mut c_void) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    let stream = state.inner.lock().unwrap_or_else(|e| e.into_inner()).stream.clone();
    if let Some(stream) = stream {
        if let Err(hr) = stream.lease() {
            return hr;
        }
    }
    shutdown_state(&state);
    S_OK
}

/// `IMFShutdown::GetShutdownStatus` (slot 4).
unsafe extern "win64" fn shutdown_get_status(this: *mut c_void, p_status: *mut u32) -> HRESULT {
    let Some((_, state)) = LIVE_REMOTE_STREAMS.pin(this, IFACE_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    let Some(out_span) =
        OutputSpan::capture(p_status as usize, size_of::<u32>(), writable_guest_span)
    else {
        return E_POINTER;
    };
    let is_shutdown = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shutdown;
    if !is_shutdown {
        return MF_E_INVALIDREQUEST;
    }
    if !out_span.publish(None, || p_status.write_unaligned(MFSHUTDOWN_COMPLETED)) {
        return E_POINTER;
    }
    S_OK
}

fn remote_shutdown_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            shutdown_qi as *const () as usize,
            shutdown_add_ref as *const () as usize,
            shutdown_release as *const () as usize,
            shutdown_shutdown as *const () as usize,
            shutdown_get_status as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported Factory: mf.dll!MFCreateSequencerSourceRemoteStream
// ============================================================================

/// Creates an in-process sequencer source remote stream wrapping a caller-supplied
/// `IMFMediaStream*` and `IMFSequencerRemoteStreamCallback*` (no PMP).
pub unsafe extern "win64" fn MFCreateSequencerSourceRemoteStream(
    p_stream: *mut c_void,
    p_callback: *mut c_void,
    pp_remote_stream: *mut *mut c_void,
) -> HRESULT {
    // Retail `0x22c1e5`: null `ppRemoteStream` -> `E_INVALIDARG`.
    if pp_remote_stream.is_null() {
        return E_INVALIDARG;
    }
    let out_addr = pp_remote_stream as usize;
    let out_len = size_of::<*mut c_void>();
    let Some(out_span) = OutputSpan::capture(out_addr, out_len, writable_guest_span) else {
        return E_POINTER;
    };

    if p_stream.is_null() || p_callback.is_null() {
        let _ = out_span.publish(None, || pp_remote_stream.write_unaligned(null_mut()));
        return E_INVALIDARG;
    }
    // Reject self-wrapping / own-object reference cycles.
    if overlaps_own_com_header(p_stream as usize, size_of::<usize>())
        || overlaps_own_com_header(p_callback as usize, size_of::<usize>())
    {
        let _ = out_span.publish(None, || pp_remote_stream.write_unaligned(null_mut()));
        return E_INVALIDARG;
    }

    // Capture both MethodWatches before zeroing `*pp_remote_stream` or calling any guest method.
    let stream_watch = match MethodWatch::capture(p_stream, [0, 1, 2, 4, 5, 9]) {
        Ok(w) => w,
        Err(hr) => {
            let _ = out_span.publish(None, || pp_remote_stream.write_unaligned(null_mut()));
            return hr;
        }
    };
    let callback_watch = match MethodWatch::capture(p_callback, [0, 1, 2, 3]) {
        Ok(w) => w,
        Err(hr) => {
            let _ = out_span.publish(None, || pp_remote_stream.write_unaligned(null_mut()));
            return hr;
        }
    };

    // Reject output slot aliasing either input object header or vtable.
    let out_range = out_addr..out_addr.saturating_add(out_len);
    if stream_watch.overlaps(out_range.clone()) || callback_watch.overlaps(out_range) {
        return E_INVALIDARG;
    }

    if !out_span.publish(None, || pp_remote_stream.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    // Require an initialized COM apartment (matches GIT registration in `CGITPtr::Set` `0x5b35c`).
    if thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(owner_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };

    // 1. Register `pCallback` in the builtin process-local GIT for `IID_IMFSequencerRemoteStreamCallback`.
    let cookie = match git_register_callback(p_callback) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let cookie_guard = GitCookieGuard::new(cookie);

    // Re-verify apartment and `pStream` identity after `pCallback`'s QI ran inside GIT registration.
    if current_apartment_id() != Some(owner_apt) {
        return CO_E_NOTINITIALIZED;
    }
    let qi_fn = match stream_watch.target(0) {
        Ok(f) => f,
        Err(hr) => return hr,
    };

    // 2. Probe whether `pStream` is agile (`IID_IAgileObject`) so cross-apartment calls are allowed
    //    only when explicitly agile (or within the same MTA/STA apartment).
    let mut agile_out: *mut c_void = null_mut();
    let agile_hr = crate::call_guest8(
        qi_fn,
        p_stream as u64,
        (&IID_IAgileObject as *const Guid) as u64,
        (&mut agile_out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let stream_agile = if agile_hr == S_OK && !agile_out.is_null() {
        if let Ok(rel_fn) = MethodWatch::capture(agile_out, [2]).and_then(|w| w.target(2)) {
            let _ = crate::call_guest8(rel_fn, agile_out as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        true
    } else {
        false
    };

    if current_apartment_id() != Some(owner_apt) {
        return CO_E_NOTINITIALIZED;
    }

    // 3. Retain `pStream` with its verified `MethodWatch`.
    let safe_stream = match SafeStreamRef::retain(p_stream, stream_watch, owner_apt, stream_agile) {
        Ok(s) => Arc::new(s),
        Err(hr) => return hr,
    };

    // 4. Construct state and allocate multi-interface COM entry (`IMFMediaStream` + `IMFShutdown`).
    let stream_id = NEXT_STREAM_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(RemoteStreamState {
        stream_id,
        inner: Mutex::new(RemoteStreamInner {
            shutdown: false,
            stream: Some(safe_stream),
            git_cookie: Some(cookie_guard.take()),
            pending_revoke_cookie: None,
            events: VecDeque::new(),
            async_sub: None,
            sync_waiters: 0,
            pump_in_flight: false,
            pump_paused: false,
            pump_stopped: false,
            pump_generation: 0,
            arming_thread: None,
            sync_rearm_requested: false,
            in_flight_requests: 0,
            pending_sample_requests: VecDeque::new(),
            next_request: 0,
        }),
        cv: Condvar::new(),
    });

    let base_ptr = match LIVE_REMOTE_STREAMS.0.alloc_interfaces(
        [remote_stream_vtable(), remote_shutdown_vtable()],
        Arc::clone(&state),
    ) {
        Ok(ptr) => ptr,
        Err(hr) => {
            shutdown_state(&state);
            return hr;
        }
    };

    // 5. Start pumping events from `pStream` (outside any lock).
    if let Err(hr) = arm_source_pump(&state) {
        let revoked = LIVE_REMOTE_STREAMS.0.revoke(base_ptr);
        shutdown_state(&state);
        drop(revoked);
        return hr;
    }

    // 6. Publish `*ppRemoteStream` atomically via `OutputSpan` (catches ABA / VirtualProtect / VirtualFree).
    let apartment_live = current_apartment_id() == Some(owner_apt) && !thread_state_closing();
    if !apartment_live || !out_span.publish(None, || pp_remote_stream.write_unaligned(base_ptr)) {
        LIVE_REMOTE_STREAMS.0.release_pinned(base_ptr, &state);
        shutdown_state(&state);
        return if apartment_live { E_POINTER } else { CO_E_NOTINITIALIZED };
    }

    S_OK
}

// ============================================================================
// Native Tests (Keep strictly at bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_qi;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::mfplat::{MFCreateAsyncResult, MFShutdown, MFStartup, MF_VERSION};
    use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
    use crate::types::E_FAIL;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    const COINIT_MULTITHREADED: u32 = 0x0;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const ME_TEST_CUSTOM: u32 = 250;
    const ME_TEST_TRANSLATED: u32 = 251;

    /// Serializes tests that toggle process-global COM/MF initialization state.
    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct ComScope(bool);

    impl ComScope {
        unsafe fn enter(coinit: u32) -> Self {
            let hr = CoInitializeEx(null_mut(), coinit);
            assert!(hr >= 0, "CoInitializeEx({coinit}) failed: {hr:#x}");
            Self(true)
        }
    }

    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct MfScope(bool);

    impl MfScope {
        unsafe fn enter() -> Self {
            let hr = MFStartup(MF_VERSION, 0);
            assert_eq!(hr, S_OK, "MFStartup failed: {hr:#x}");
            Self(true)
        }
    }

    impl Drop for MfScope {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
    }

    // ---- PrivateComTable-backed mock IMFMediaStream ----

    struct MockPendingGetEvent {
        cb: *mut c_void,
        cb_watch: MethodWatch<3>,
    }

    unsafe impl Send for MockPendingGetEvent {}
    unsafe impl Sync for MockPendingGetEvent {}

    impl Drop for MockPendingGetEvent {
        fn drop(&mut self) {
            unsafe {
                if let Ok(rel) = self.cb_watch.target(2) {
                    let _ = crate::call_guest8(rel, self.cb as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }

    struct MockStreamState {
        agile: bool,
        sync_deliver_on_begin: bool,
        begin_fail_hr: AtomicI32,
        begin_calls: AtomicUsize,
        end_calls: AtomicUsize,
        request_calls: AtomicUsize,
        last_token: AtomicU64,
        reentrant_remote: AtomicU64,
        reentrant_depth: AtomicUsize,
        reentrant_last_hr: AtomicI32,
        on_begin_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        on_request: Mutex<Option<Box<dyn FnOnce() -> HRESULT + Send>>>,
        pending_events: Mutex<VecDeque<u32>>,
        waiting_cb: Mutex<Option<MockPendingGetEvent>>,
        delivered_met: Mutex<Option<u32>>,
    }

    impl MockStreamState {
        fn new(agile: bool) -> Arc<Self> {
            Arc::new(Self {
                agile,
                sync_deliver_on_begin: false,
                begin_fail_hr: AtomicI32::new(S_OK),
                begin_calls: AtomicUsize::new(0),
                end_calls: AtomicUsize::new(0),
                request_calls: AtomicUsize::new(0),
                last_token: AtomicU64::new(0),
                reentrant_remote: AtomicU64::new(0),
                reentrant_depth: AtomicUsize::new(0),
                reentrant_last_hr: AtomicI32::new(S_OK),
                on_begin_hook: Mutex::new(None),
                on_request: Mutex::new(None),
                pending_events: Mutex::new(VecDeque::new()),
                waiting_cb: Mutex::new(None),
                delivered_met: Mutex::new(None),
            })
        }

        /// Triggers delivery of one event to the currently armed `BeginGetEvent` callback.
        unsafe fn fire_event(&self, met: u32) -> bool {
            let pending = {
                let mut wait = self.waiting_cb.lock().unwrap_or_else(|e| e.into_inner());
                wait.take()
            };
            let Some(pending) = pending else {
                self.pending_events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(met);
                return false;
            };
            *self.delivered_met.lock().unwrap_or_else(|e| e.into_inner()) = Some(met);
            let mut dummy_res: *mut c_void = null_mut();
            let hr = MFCreateAsyncResult(null_mut(), null_mut(), null_mut(), &mut dummy_res);
            assert_eq!(hr, S_OK);
            let res_guard = ComPtr::from_raw(dummy_res).unwrap();
            let invoke_fn = pending.cb_watch.target(4).unwrap();
            let _ = crate::call_guest8(
                invoke_fn,
                pending.cb as u64,
                res_guard.as_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            drop(res_guard);
            drop(pending);
            true
        }
    }

    static TEST_STREAMS: LazyLock<PrivateComTable<MockStreamState>> =
        LazyLock::new(|| PrivateComTable::new(128));

    fn test_writable(p: *mut *mut c_void) -> bool {
        !p.is_null() && inaccessible(p as usize, size_of::<*mut c_void>(), true).is_none()
    }

    unsafe extern "win64" fn mock_stream_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_STREAMS.pin(this) else {
            return E_INVALIDARG;
        };
        if st.agile {
            TEST_STREAMS.query_interface(
                this,
                riid,
                ppv,
                &[IID_IMFMediaEventGenerator, IID_IMFMediaStream, IID_IAgileObject],
                test_writable,
            )
        } else {
            TEST_STREAMS.query_interface(
                this,
                riid,
                ppv,
                &[IID_IMFMediaEventGenerator, IID_IMFMediaStream],
                test_writable,
            )
        }
    }

    unsafe extern "win64" fn mock_stream_add_ref(this: *mut c_void) -> u32 {
        TEST_STREAMS.add_ref(this)
    }

    unsafe extern "win64" fn mock_stream_release(this: *mut c_void) -> u32 {
        let (refs, dropped) = TEST_STREAMS.release(this);
        drop(dropped);
        refs
    }

    unsafe extern "win64" fn mock_stream_get_event(
        _this: *mut c_void,
        _flags: u32,
        _pp_ev: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_stream_begin_get_event(
        this: *mut c_void,
        p_callback: *mut c_void,
        _punk_state: *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_STREAMS.pin(this) else {
            return E_INVALIDARG;
        };
        st.begin_calls.fetch_add(1, Ordering::SeqCst);
        let hook = st.on_begin_hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(f) = hook {
            f();
        }
        let fail_hr = st.begin_fail_hr.load(Ordering::SeqCst);
        if fail_hr < 0 {
            return fail_hr;
        }
        let Ok(cb_watch) = MethodWatch::capture(p_callback, [1, 2, 4]) else {
            return E_POINTER;
        };
        let add_ref = cb_watch.target(1).unwrap();
        let _ = crate::call_guest8(add_ref, p_callback as u64, 0, 0, 0, 0, 0, 0, 0);
        let pending = MockPendingGetEvent {
            cb: p_callback,
            cb_watch,
        };
        let immediate_met = {
            let mut q = st.pending_events.lock().unwrap_or_else(|e| e.into_inner());
            if st.sync_deliver_on_begin {
                q.pop_front()
            } else {
                None
            }
        };
        if let Some(met) = immediate_met {
            *st.delivered_met.lock().unwrap_or_else(|e| e.into_inner()) = Some(met);
            let mut dummy_res: *mut c_void = null_mut();
            assert_eq!(
                MFCreateAsyncResult(null_mut(), null_mut(), null_mut(), &mut dummy_res),
                S_OK
            );
            let res_guard = ComPtr::from_raw(dummy_res).unwrap();
            let invoke_fn = pending.cb_watch.target(4).unwrap();
            let _ = crate::call_guest8(
                invoke_fn,
                pending.cb as u64,
                res_guard.as_ptr() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            drop(res_guard);
            drop(pending);
            return S_OK;
        }
        let prev = {
            let mut wait = st.waiting_cb.lock().unwrap_or_else(|e| e.into_inner());
            wait.replace(pending)
        };
        drop(prev);
        S_OK
    }

    unsafe extern "win64" fn mock_stream_end_get_event(
        this: *mut c_void,
        _p_result: *mut c_void,
        pp_event: *mut *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_STREAMS.pin(this) else {
            return E_INVALIDARG;
        };
        st.end_calls.fetch_add(1, Ordering::SeqCst);
        let met = st
            .delivered_met
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or(ME_MEDIA_SAMPLE);
        MFCreateMediaEvent(met, &Guid::ZERO, S_OK, null(), pp_event)
    }

    unsafe extern "win64" fn mock_stream_queue_event(
        _this: *mut c_void,
        _met: u32,
        _ext: *const Guid,
        _hr: HRESULT,
        _pv: *const u8,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_stream_get_source(
        _this: *mut c_void,
        _out: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_stream_get_sd(
        _this: *mut c_void,
        _out: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_stream_request_sample(
        this: *mut c_void,
        p_token: *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_STREAMS.pin(this) else {
            return E_INVALIDARG;
        };
        st.request_calls.fetch_add(1, Ordering::SeqCst);
        st.last_token.store(p_token as u64, Ordering::SeqCst);
        let hook = st.on_request.lock().unwrap().take();
        if let Some(f) = hook {
            return f();
        }

        let reentrant = st.reentrant_remote.load(Ordering::SeqCst) as *mut c_void;
        if !reentrant.is_null() {
            let depth = st.reentrant_depth.fetch_add(1, Ordering::SeqCst);
            if depth < MAX_IN_FLIGHT_REQUESTS + 2 {
                let hr = com_call_slot(reentrant, 9, 0, 0, 0);
                if hr < 0 {
                    st.reentrant_last_hr.store(hr, Ordering::SeqCst);
                }
            }
        }
        S_OK
    }

    fn mock_stream_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_stream_qi as *const () as usize,
                mock_stream_add_ref as *const () as usize,
                mock_stream_release as *const () as usize,
                mock_stream_get_event as *const () as usize,
                mock_stream_begin_get_event as *const () as usize,
                mock_stream_end_get_event as *const () as usize,
                mock_stream_queue_event as *const () as usize,
                mock_stream_get_source as *const () as usize,
                mock_stream_get_sd as *const () as usize,
                mock_stream_request_sample as *const () as usize,
            ]
        })
    }

    // ---- PrivateComTable-backed mock IMFSequencerRemoteStreamCallback ----

    #[derive(Clone, Copy)]
    enum TranslateAction {
        Original,
        Drop,
        Translated(u32),
        Fail(HRESULT),
        ShutdownRemote(usize),
    }

    struct MockCallbackState {
        agile: bool,
        support_callback_iid: bool,
        calls: AtomicUsize,
        actions: Mutex<VecDeque<TranslateAction>>,
    }

    impl MockCallbackState {
        fn new(agile: bool) -> Arc<Self> {
            Arc::new(Self {
                agile,
                support_callback_iid: true,
                calls: AtomicUsize::new(0),
                actions: Mutex::new(VecDeque::new()),
            })
        }
    }

    static TEST_CALLBACKS: LazyLock<PrivateComTable<MockCallbackState>> =
        LazyLock::new(|| PrivateComTable::new(128));

    unsafe extern "win64" fn mock_cb_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_CALLBACKS.pin(this) else {
            return E_INVALIDARG;
        };
        if !st.support_callback_iid {
            return TEST_CALLBACKS.query_interface(this, riid, ppv, &[], test_writable);
        }
        if st.agile {
            TEST_CALLBACKS.query_interface(
                this,
                riid,
                ppv,
                &[IID_IMF_SEQUENCER_REMOTE_STREAM_CALLBACK, IID_IAgileObject],
                test_writable,
            )
        } else {
            TEST_CALLBACKS.query_interface(
                this,
                riid,
                ppv,
                &[IID_IMF_SEQUENCER_REMOTE_STREAM_CALLBACK],
                test_writable,
            )
        }
    }

    unsafe extern "win64" fn mock_cb_add_ref(this: *mut c_void) -> u32 {
        TEST_CALLBACKS.add_ref(this)
    }

    unsafe extern "win64" fn mock_cb_release(this: *mut c_void) -> u32 {
        let (refs, dropped) = TEST_CALLBACKS.release(this);
        drop(dropped);
        refs
    }

    unsafe extern "win64" fn mock_cb_translate(
        this: *mut c_void,
        _p_ev: *mut c_void,
        p_status: *mut u32,
        pp_out_ev: *mut *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_CALLBACKS.pin(this) else {
            return E_INVALIDARG;
        };
        st.calls.fetch_add(1, Ordering::SeqCst);
        pp_out_ev.write_unaligned(null_mut());
        let action = st
            .actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .unwrap_or(TranslateAction::Original);
        match action {
            TranslateAction::Original => {
                p_status.write_unaligned(TRANSLATE_STATUS_ORIGINAL);
                S_OK
            }
            TranslateAction::Drop => {
                p_status.write_unaligned(2);
                S_OK
            }
            TranslateAction::Translated(new_met) => {
                let hr = MFCreateMediaEvent(new_met, &Guid::ZERO, S_OK, null(), pp_out_ev);
                if hr < 0 {
                    return hr;
                }
                p_status.write_unaligned(TRANSLATE_STATUS_TRANSLATED);
                S_OK
            }
            TranslateAction::Fail(hr) => hr,
            TranslateAction::ShutdownRemote(remote_addr) => {
                let mut sd: *mut c_void = null_mut();
                if com_call_qi(remote_addr as *mut c_void, &IID_IMFShutdown, &mut sd) == S_OK {
                    let _ = com_call_slot(sd, 3, 0, 0, 0);
                    let _ = com_call_slot(sd, 2, 0, 0, 0);
                }
                p_status.write_unaligned(TRANSLATE_STATUS_ORIGINAL);
                S_OK
            }
        }
    }

    fn mock_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_cb_qi as *const () as usize,
                mock_cb_add_ref as *const () as usize,
                mock_cb_release as *const () as usize,
                mock_cb_translate as *const () as usize,
            ]
        })
    }

    // ---- Mock downstream IMFAsyncCallback for BeginGetEvent/EndGetEvent tests ----

    struct ConsumerCbState {
        remote: *mut c_void,
        done: Mutex<Option<(HRESULT, Option<u32>)>>,
        cv: Condvar,
    }

    unsafe impl Send for ConsumerCbState {}
    unsafe impl Sync for ConsumerCbState {}

    static TEST_CONSUMER_CBS: LazyLock<PrivateComTable<ConsumerCbState>> =
        LazyLock::new(|| PrivateComTable::new(64));

    unsafe extern "win64" fn consumer_cb_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        TEST_CONSUMER_CBS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback], test_writable)
    }

    unsafe extern "win64" fn consumer_cb_add_ref(this: *mut c_void) -> u32 {
        TEST_CONSUMER_CBS.add_ref(this)
    }

    unsafe extern "win64" fn consumer_cb_release(this: *mut c_void) -> u32 {
        let (refs, dropped) = TEST_CONSUMER_CBS.release(this);
        drop(dropped);
        refs
    }

    unsafe extern "win64" fn consumer_cb_get_params(
        _this: *mut c_void,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn consumer_cb_invoke(
        this: *mut c_void,
        p_result: *mut c_void,
    ) -> HRESULT {
        let Some(st) = TEST_CONSUMER_CBS.pin(this) else {
            return E_INVALIDARG;
        };
        let mut ev: *mut c_void = null_mut();
        let hr = com_call_slot(
            st.remote,
            5,
            p_result as u64,
            (&mut ev as *mut *mut c_void) as u64,
            0,
        );
        let met = if hr == S_OK && !ev.is_null() {
            let mut t = 0u32;
            let _ = com_call_slot(ev, 33, (&mut t as *mut u32) as u64, 0, 0);
            let _ = com_call_slot(ev, 2, 0, 0, 0);
            Some(t)
        } else {
            None
        };
        *st.done.lock().unwrap_or_else(|e| e.into_inner()) = Some((hr, met));
        st.cv.notify_all();
        S_OK
    }

    fn consumer_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                consumer_cb_qi as *const () as usize,
                consumer_cb_add_ref as *const () as usize,
                consumer_cb_release as *const () as usize,
                consumer_cb_get_params as *const () as usize,
                consumer_cb_invoke as *const () as usize,
            ]
        })
    }

    // ---- Simple IUnknown token for RequestSample tests ----

    struct TokenState {
        add_ref_calls: AtomicUsize,
        release_calls: AtomicUsize,
        reentrant_remote: AtomicU64,
        active_add_ref_depth: AtomicUsize,
        peak_add_ref_depth: AtomicUsize,
        reentrant_attempts: AtomicUsize,
        reentrant_ok: AtomicUsize,
        reentrant_rejections: AtomicUsize,
        reentrant_last_hr: AtomicI32,
    }

    impl TokenState {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                add_ref_calls: AtomicUsize::new(0),
                release_calls: AtomicUsize::new(0),
                reentrant_remote: AtomicU64::new(0),
                active_add_ref_depth: AtomicUsize::new(0),
                peak_add_ref_depth: AtomicUsize::new(0),
                reentrant_attempts: AtomicUsize::new(0),
                reentrant_ok: AtomicUsize::new(0),
                reentrant_rejections: AtomicUsize::new(0),
                reentrant_last_hr: AtomicI32::new(S_OK),
            })
        }
    }

    static TEST_TOKENS: LazyLock<PrivateComTable<TokenState>> =
        LazyLock::new(|| PrivateComTable::new(64));

    unsafe extern "win64" fn token_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        TEST_TOKENS.query_interface(this, riid, ppv, &[], test_writable)
    }

    unsafe extern "win64" fn token_add_ref(this: *mut c_void) -> u32 {
        let refs = TEST_TOKENS.add_ref(this);
        if refs == 0 {
            return 0;
        }
        if let Some(st) = TEST_TOKENS.pin(this) {
            st.add_ref_calls.fetch_add(1, Ordering::SeqCst);
            let reentrant = st.reentrant_remote.load(Ordering::SeqCst) as *mut c_void;
            if !reentrant.is_null() {
                let active = st.active_add_ref_depth.fetch_add(1, Ordering::SeqCst) + 1;
                st.peak_add_ref_depth.fetch_max(active, Ordering::SeqCst);
                st.reentrant_attempts.fetch_add(1, Ordering::SeqCst);
                if active <= MAX_IN_FLIGHT_REQUESTS + 2 {
                    let hr = com_call_slot(reentrant, 9, this as u64, 0, 0);
                    if hr < 0 {
                        st.reentrant_rejections.fetch_add(1, Ordering::SeqCst);
                        st.reentrant_last_hr.store(hr, Ordering::SeqCst);
                    } else {
                        st.reentrant_ok.fetch_add(1, Ordering::SeqCst);
                    }
                }
                st.active_add_ref_depth.fetch_sub(1, Ordering::SeqCst);
            }
        }
        refs
    }

    unsafe extern "win64" fn token_release(this: *mut c_void) -> u32 {
        let pinned = TEST_TOKENS.pin(this);
        let (refs, dropped) = TEST_TOKENS.release(this);
        if let Some(st) = pinned.as_ref().or(dropped.as_ref()) {
            st.release_calls.fetch_add(1, Ordering::SeqCst);
        }
        drop(dropped);
        drop(pinned);
        refs
    }

    fn token_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                token_qi as *const () as usize,
                token_add_ref as *const () as usize,
                token_release as *const () as usize,
            ]
        })
    }

    unsafe fn get_event_type(ev: *mut c_void) -> u32 {
        let mut met = 0u32;
        assert_eq!(com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0), S_OK);
        met
    }

    unsafe fn call_shutdown(remote: *mut c_void) -> HRESULT {
        let mut sd: *mut c_void = null_mut();
        assert_eq!(com_call_qi(remote, &IID_IMFShutdown, &mut sd), S_OK);
        let hr = com_call_slot(sd, 3, 0, 0, 0);
        let _ = com_call_slot(sd, 2, 0, 0, 0);
        hr
    }

    #[test]
    fn parameter_validation_com_init_and_cycle_rejection() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Uninitialized COM thread -> CO_E_NOTINITIALIZED when no process MTA is active.
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS.alloc(mock_cb_vtable(), cb_st).unwrap();

            let (had_apt, join_hr) = std::thread::spawn({
                let s = stream_ptr as usize;
                let c = cb_ptr as usize;
                move || {
                    let had_apt = current_apartment_id().is_some();
                    let mut out: *mut c_void = 0x1234 as *mut c_void;
                    let hr = MFCreateSequencerSourceRemoteStream(
                        s as *mut c_void,
                        c as *mut c_void,
                        &mut out,
                    );
                    if hr == S_OK && !out.is_null() {
                        let _ = call_shutdown(out);
                        let _ = com_call_slot(out, 2, 0, 0, 0);
                    } else {
                        assert!(out.is_null());
                    }
                    (had_apt, hr)
                }
            })
            .join()
            .unwrap();
            if !had_apt {
                assert_eq!(join_hr, CO_E_NOTINITIALIZED);
            }

            let _com = ComScope::enter(COINIT_MULTITHREADED);

            // Failing initial BeginGetEvent aborts creation cleanly with zero leak.
            stream_st.begin_fail_hr.store(MF_E_SHUTDOWN, Ordering::SeqCst);
            let mut fail_out: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut fail_out),
                MF_E_SHUTDOWN
            );
            assert!(fail_out.is_null());
            stream_st.begin_fail_hr.store(S_OK, Ordering::SeqCst);

            // Null ppRemoteStream -> E_INVALIDARG (retail 0x22c1e5).
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, null_mut()),
                E_INVALIDARG
            );

            // Read-only ppRemoteStream -> E_POINTER.
            let ro = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
            assert!(!ro.is_null());
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, ro.cast()),
                E_POINTER
            );
            VirtualFree(ro, 0, MEM_RELEASE);

            // Null pStream or null pCallback -> E_INVALIDARG and zeroed out slot.
            let mut out: *mut c_void = 0xdead_beefusize as *mut c_void;
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(null_mut(), cb_ptr, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            out = 0xdead_beefusize as *mut c_void;
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, null_mut(), &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            // Callback that refuses QI(IID_IMFSequencerRemoteStreamCallback) -> E_NOINTERFACE.
            let mut bad_cb_inner = MockCallbackState::new(true);
            Arc::get_mut(&mut bad_cb_inner).unwrap().support_callback_iid = false;
            let bad_cb = TEST_CALLBACKS.alloc(mock_cb_vtable(), bad_cb_inner).unwrap();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, bad_cb, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            let _ = com_call_slot(bad_cb, 2, 0, 0, 0);

            // Valid creation, then reject self-wrapping cycle.
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut out),
                S_OK
            );
            assert!(!out.is_null());
            let mut nested: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(out, cb_ptr, &mut nested),
                E_INVALIDARG
            );
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, out, &mut nested),
                E_INVALIDARG
            );

            assert_eq!(call_shutdown(out), S_OK);
            assert_eq!(com_call_slot(out, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn qi_identity_notimpl_shutdown_status_and_cycle_free_drop() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let stream_ptr = TEST_STREAMS.alloc(mock_stream_vtable(), stream_st).unwrap();
            let cb_ptr = TEST_CALLBACKS.alloc(mock_cb_vtable(), cb_st).unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );

            // QI identity across IUnknown, IMFMediaEventGenerator, IMFMediaStream, and IMFShutdown.
            let mut p_unk: *mut c_void = null_mut();
            let mut p_meg: *mut c_void = null_mut();
            let mut p_ms: *mut c_void = null_mut();
            let mut p_sd: *mut c_void = null_mut();
            let mut p_back: *mut c_void = null_mut();
            let mut p_bogus: *mut c_void = 0x1 as *mut c_void;

            assert_eq!(com_call_qi(remote, &IID_IUnknown, &mut p_unk), S_OK);
            assert_eq!(com_call_qi(remote, &IID_IMFMediaEventGenerator, &mut p_meg), S_OK);
            assert_eq!(com_call_qi(remote, &IID_IMFMediaStream, &mut p_ms), S_OK);
            assert_eq!(com_call_qi(remote, &IID_IMFShutdown, &mut p_sd), S_OK);
            assert_eq!(p_unk, remote);
            assert_eq!(p_meg, remote);
            assert_eq!(p_ms, remote);
            assert_eq!(p_sd as usize, remote as usize + size_of::<usize>());
            assert_eq!(com_call_qi(p_sd, &IID_IUnknown, &mut p_back), S_OK);
            assert_eq!(p_back, remote);
            assert_eq!(com_call_qi(remote, &Guid::ZERO, &mut p_bogus), E_NOINTERFACE);
            assert!(p_bogus.is_null());
            // Call slot 0 directly so com_call_qi's own null-out check does not mask remote_qi.
            assert_eq!(
                com_call_slot(remote, 0, (&IID_IUnknown as *const Guid) as u64, 0, 0),
                E_INVALIDARG
            );

            // GetMediaSource & GetStreamDescriptor -> E_NOTIMPL.
            let mut dummy: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(remote, 7, (&mut dummy as *mut *mut c_void) as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(
                com_call_slot(remote, 8, (&mut dummy as *mut *mut c_void) as u64, 0, 0),
                E_NOTIMPL
            );

            // GetShutdownStatus before and after Shutdown.
            let mut sd_status = 99u32;
            assert_eq!(
                com_call_slot(p_sd, 4, (&mut sd_status as *mut u32) as u64, 0, 0),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(com_call_slot(p_sd, 3, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(p_sd, 4, (&mut sd_status as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(sd_status, MFSHUTDOWN_COMPLETED);
            // Idempotent Shutdown.
            assert_eq!(com_call_slot(p_sd, 3, 0, 0, 0), S_OK);

            // Release all interfaces cleanly.
            let _ = com_call_slot(p_back, 2, 0, 0, 0);
            let _ = com_call_slot(p_sd, 2, 0, 0, 0);
            let _ = com_call_slot(p_ms, 2, 0, 0, 0);
            let _ = com_call_slot(p_meg, 2, 0, 0, 0);
            let _ = com_call_slot(p_unk, 2, 0, 0, 0);
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);

            // Second instance: release WITHOUT calling Shutdown() — Weak pump callback prevents leak.
            let mut remote2: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote2),
                S_OK
            );
            assert_eq!(com_call_slot(remote2, 2, 0, 0, 0), 0);

            // Both caller objects drop to refcount 0 cleanly.
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn event_pumping_sample_bypass_and_translate_statuses() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            {
                let mut acts = cb_st.actions.lock().unwrap();
                acts.push_back(TranslateAction::Original);
                acts.push_back(TranslateAction::Drop);
                acts.push_back(TranslateAction::Translated(ME_TEST_TRANSLATED));
                acts.push_back(TranslateAction::Fail(E_FAIL));
            }
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS
                .alloc(mock_cb_vtable(), Arc::clone(&cb_st))
                .unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );
            assert_eq!(stream_st.begin_calls.load(Ordering::SeqCst), 1);

            // 1. ME_MEDIA_SAMPLE bypasses TranslateEvent completely.
            assert!(stream_st.fire_event(ME_MEDIA_SAMPLE));
            assert_eq!(cb_st.calls.load(Ordering::SeqCst), 0);
            assert_eq!(stream_st.begin_calls.load(Ordering::SeqCst), 2);
            let mut ev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(get_event_type(ev), ME_MEDIA_SAMPLE);
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            // 2. Non-sample event with status 1 (original) -> original forwarded.
            assert!(stream_st.fire_event(ME_TEST_CUSTOM));
            assert_eq!(cb_st.calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(get_event_type(ev), ME_TEST_CUSTOM);
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            // 3. Non-sample event with status 2 (drop) -> nothing queued, pump still re-armed.
            assert!(stream_st.fire_event(ME_TEST_CUSTOM));
            assert_eq!(cb_st.calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                MF_E_NO_EVENTS_AVAILABLE
            );

            // 4. Non-sample event with status 3 (translated) -> translated event forwarded.
            assert!(stream_st.fire_event(ME_TEST_CUSTOM));
            assert_eq!(cb_st.calls.load(Ordering::SeqCst), 3);
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(get_event_type(ev), ME_TEST_TRANSLATED);
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            // 5. TranslateEvent failure stops pumping (no further BeginGetEvent re-arm).
            let before_fail_begins = stream_st.begin_calls.load(Ordering::SeqCst);
            assert!(stream_st.fire_event(ME_TEST_CUSTOM));
            assert_eq!(cb_st.calls.load(Ordering::SeqCst), 4);
            assert_eq!(stream_st.begin_calls.load(Ordering::SeqCst), before_fail_begins);
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                MF_E_NO_EVENTS_AVAILABLE
            );

            assert_eq!(call_shutdown(remote), S_OK);
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn async_begin_end_queue_event_and_shutdown_wakes_waiters() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let _mf = MfScope::enter();

            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS.alloc(mock_cb_vtable(), cb_st).unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );

            // Direct QueueEvent + GetEvent round-trip.
            assert_eq!(
                com_call_slot(remote, 6, ME_TEST_CUSTOM as u64, (&Guid::ZERO as *const Guid) as u64, S_OK as u32 as u64),
                S_OK
            );
            let mut ev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(get_event_type(ev), ME_TEST_CUSTOM);
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            // Async BeginGetEvent + pump delivery + MF_E_MULTIPLE_SUBSCRIBERS check.
            let consumer_st = Arc::new(ConsumerCbState {
                remote,
                done: Mutex::new(None),
                cv: Condvar::new(),
            });
            let consumer_cb = TEST_CONSUMER_CBS
                .alloc(consumer_cb_vtable(), Arc::clone(&consumer_st))
                .unwrap();
            assert_eq!(com_call_slot(remote, 4, consumer_cb as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(remote, 4, consumer_cb as u64, 0, 0),
                MF_E_MULTIPLE_SUBSCRIBERS
            );

            assert!(stream_st.fire_event(ME_MEDIA_SAMPLE));
            let res = {
                let mut g = consumer_st.done.lock().unwrap();
                while g.is_none() {
                    let (ng, timeout) = consumer_st
                        .cv
                        .wait_timeout(g, Duration::from_secs(3))
                        .unwrap();
                    assert!(!timeout.timed_out(), "BeginGetEvent callback timed out");
                    g = ng;
                }
                g.take().unwrap()
            };
            assert_eq!(res, (S_OK, Some(ME_MEDIA_SAMPLE)));

            // Waiting BeginGetEvent woken with MF_E_SHUTDOWN on Shutdown().
            assert_eq!(com_call_slot(remote, 4, consumer_cb as u64, 0, 0), S_OK);
            assert_eq!(call_shutdown(remote), S_OK);
            let sd_res = {
                let mut g = consumer_st.done.lock().unwrap();
                while g.is_none() {
                    let (ng, timeout) = consumer_st
                        .cv
                        .wait_timeout(g, Duration::from_secs(3))
                        .unwrap();
                    assert!(!timeout.timed_out(), "Shutdown wake timed out");
                    g = ng;
                }
                g.take().unwrap()
            };
            assert_eq!(sd_res, (MF_E_SHUTDOWN, None));

            // Post-shutdown BeginGetEvent/GetEvent/QueueEvent -> MF_E_SHUTDOWN.
            assert_eq!(
                com_call_slot(remote, 4, consumer_cb as u64, 0, 0),
                MF_E_SHUTDOWN
            );
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                MF_E_SHUTDOWN
            );

            // Blocking sync GetEvent(0, &ev) woken by Shutdown() with MF_E_SHUTDOWN.
            let mut remote_sync: *mut c_void = null_mut();
            let stream_st2 = MockStreamState::new(true);
            let stream_ptr2 = TEST_STREAMS.alloc(mock_stream_vtable(), stream_st2).unwrap();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr2, cb_ptr, &mut remote_sync),
                S_OK
            );
            let sync_addr = remote_sync as usize;
            let waiter = std::thread::spawn(move || {
                let mut blocked_ev: *mut c_void = 0x1 as *mut c_void;
                let hr = com_call_slot(
                    sync_addr as *mut c_void,
                    3,
                    0,
                    (&mut blocked_ev as *mut *mut c_void) as u64,
                    0,
                );
                assert!(blocked_ev.is_null());
                hr
            });
            std::thread::sleep(Duration::from_millis(20));
            assert_eq!(call_shutdown(remote_sync), S_OK);
            assert_eq!(waiter.join().unwrap(), MF_E_SHUTDOWN);
            assert_eq!(com_call_slot(remote_sync, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr2, 2, 0, 0, 0), 0);

            let _ = com_call_slot(consumer_cb, 2, 0, 0, 0);
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn request_sample_tokens_bounds_and_reentrancy() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS.alloc(mock_cb_vtable(), cb_st).unwrap();
            let token_ptr = TEST_TOKENS.alloc(token_vtable(), TokenState::new()).unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );

            // Forward token & null token.
            assert_eq!(com_call_slot(remote, 9, token_ptr as u64, 0, 0), S_OK);
            assert_eq!(stream_st.last_token.load(Ordering::SeqCst), token_ptr as u64);

            // A failed request can synchronously end the stream and let a
            // nested request through. The nested credit must remain charged.
            let source = Arc::clone(&stream_st);
            let remote_addr = remote as usize;
            *stream_st.on_request.lock().unwrap() = Some(Box::new(move || {
                assert!(source.fire_event(ME_END_OF_STREAM));
                assert_eq!(com_call_slot(remote_addr as *mut c_void, 9, 0, 0, 0), S_OK);
                E_UNEXPECTED
            }));
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), E_UNEXPECTED);
            let mut terminal = null_mut::<c_void>();
            assert_eq!(com_call_slot(remote, 3, MF_EVENT_FLAG_NO_WAIT as u64,
                (&mut terminal as *mut *mut c_void) as u64, 0), S_OK);
            let _ = com_call_slot(terminal, 2, 0, 0, 0);

            // Fill remaining pending sample request budget.
            for _ in 1..MAX_PENDING_SAMPLE_REQUESTS {
                assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);
            }
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), MF_E_NOTACCEPTING);

            // Delivering ME_MEDIA_SAMPLE restores credit.
            assert!(stream_st.fire_event(ME_MEDIA_SAMPLE));
            let mut ev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            let _ = com_call_slot(ev, 2, 0, 0, 0);
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);

            // ME_END_OF_STREAM resets pending request credits; test bounded reentrant RequestSample.
            assert!(stream_st.fire_event(ME_END_OF_STREAM));
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            stream_st
                .reentrant_remote
                .store(remote as u64, Ordering::SeqCst);
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);
            assert_eq!(stream_st.reentrant_depth.load(Ordering::SeqCst), MAX_IN_FLIGHT_REQUESTS);
            assert_eq!(
                stream_st.reentrant_last_hr.load(Ordering::SeqCst),
                MF_E_NOTACCEPTING
            );
            stream_st.reentrant_remote.store(0, Ordering::SeqCst);

            // Post-shutdown RequestSample -> MF_E_SHUTDOWN.
            assert_eq!(call_shutdown(remote), S_OK);
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), MF_E_SHUTDOWN);

            assert_eq!(com_call_slot(token_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn reentrant_shutdown_output_span_and_backpressure_guards() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);

            // 1. Reentrant Shutdown from inside TranslateEvent completes with no deadlock or leak.
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS
                .alloc(mock_cb_vtable(), Arc::clone(&cb_st))
                .unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );
            cb_st
                .actions
                .lock()
                .unwrap()
                .push_back(TranslateAction::ShutdownRemote(remote as usize));
            assert!(stream_st.fire_event(ME_TEST_CUSTOM));
            let mut ev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                MF_E_SHUTDOWN
            );
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);

            // 2. OutputSpan catches VirtualProtect(PAGE_READONLY) during BeginGetEvent.
            let page = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            let page_addr = page as usize;
            *stream_st.on_begin_hook.lock().unwrap() = Some(Box::new(move || {
                let mut old = 0u32;
                let _ = VirtualProtect(page_addr as *mut c_void, 4096, PAGE_READONLY, &mut old);
            }));
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, page.cast()),
                E_POINTER
            );
            VirtualFree(page, 0, MEM_RELEASE);

            // 3. OutputSpan catches HeapFree + HeapAlloc reuse (ABA) during BeginGetEvent.
            let heap = GetProcessHeap();
            let slot = HeapAlloc(heap, 0, size_of::<*mut c_void>());
            assert!(!slot.is_null());
            let slot_addr = slot as usize;
            let heap_addr = heap as usize;
            let reused_slot = Arc::new(AtomicU64::new(0));
            let reused_clone = Arc::clone(&reused_slot);
            *stream_st.on_begin_hook.lock().unwrap() = Some(Box::new(move || {
                let _ = HeapFree(heap_addr as *mut c_void, 0, slot_addr as *mut c_void);
                let fresh = HeapAlloc(heap_addr as *mut c_void, 0, size_of::<*mut c_void>());
                reused_clone.store(fresh as u64, Ordering::SeqCst);
            }));
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, slot.cast()),
                E_POINTER
            );
            let fresh = reused_slot.load(Ordering::SeqCst) as *mut c_void;
            if !fresh.is_null() {
                let _ = HeapFree(heap, 0, fresh);
            }

            // 4. MethodWatch catches guest stream vtable tampering before RequestSample.
            let heap_stream = HeapAlloc(heap, 0, size_of::<usize>()).cast::<*const usize>();
            assert!(!heap_stream.is_null());
            static ALT_CALLS: AtomicUsize = AtomicUsize::new(0);
            ALT_CALLS.store(0, Ordering::SeqCst);
            unsafe extern "win64" fn raw_ok(_this: *mut c_void) -> u32 {
                1
            }
            unsafe extern "win64" fn raw_qi(
                _this: *mut c_void,
                _riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                if !ppv.is_null() {
                    ppv.write_unaligned(null_mut());
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn raw_begin(
                _this: *mut c_void,
                _cb: *mut c_void,
                _st: *mut c_void,
            ) -> HRESULT {
                S_OK
            }
            unsafe extern "win64" fn raw_end(
                _this: *mut c_void,
                _res: *mut c_void,
                _ev: *mut *mut c_void,
            ) -> HRESULT {
                E_FAIL
            }
            unsafe extern "win64" fn raw_req(_this: *mut c_void, _tok: *mut c_void) -> HRESULT {
                S_OK
            }
            unsafe extern "win64" fn alt_req(_this: *mut c_void, _tok: *mut c_void) -> HRESULT {
                ALT_CALLS.fetch_add(1, Ordering::SeqCst);
                S_OK
            }
            static ORIG_RAW_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
            static ALT_RAW_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
            let orig_vtbl = register_vtable_once(&ORIG_RAW_VTBL, || {
                [
                    raw_qi as *const () as usize,
                    raw_ok as *const () as usize,
                    raw_ok as *const () as usize,
                    mock_stream_get_event as *const () as usize,
                    raw_begin as *const () as usize,
                    raw_end as *const () as usize,
                    mock_stream_queue_event as *const () as usize,
                    mock_stream_get_source as *const () as usize,
                    mock_stream_get_sd as *const () as usize,
                    raw_req as *const () as usize,
                ]
            });
            let alt_vtbl = register_vtable_once(&ALT_RAW_VTBL, || {
                [
                    raw_qi as *const () as usize,
                    raw_ok as *const () as usize,
                    raw_ok as *const () as usize,
                    mock_stream_get_event as *const () as usize,
                    raw_begin as *const () as usize,
                    raw_end as *const () as usize,
                    mock_stream_queue_event as *const () as usize,
                    mock_stream_get_source as *const () as usize,
                    mock_stream_get_sd as *const () as usize,
                    alt_req as *const () as usize,
                ]
            });
            heap_stream.write_unaligned(orig_vtbl);
            let mut tamper_remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(heap_stream.cast(), cb_ptr, &mut tamper_remote),
                S_OK
            );
            // Swap vtable pointer on the guest heap object -> MethodWatch rejects RequestSample.
            heap_stream.write_unaligned(alt_vtbl);
            assert_eq!(com_call_slot(tamper_remote, 9, 0, 0, 0), E_POINTER);
            assert_eq!(ALT_CALLS.load(Ordering::SeqCst), 0);
            assert_eq!(call_shutdown(tamper_remote), S_OK);
            assert_eq!(com_call_slot(tamper_remote, 2, 0, 0, 0), 0);
            let _ = HeapFree(heap, 0, heap_stream.cast());

            // 5. Synchronous burst > MAX_SYNC_PUMP_STEPS pauses cleanly without stack overflow,
            //    and draining via GetEvent resumes pumping.
            let mut burst_st = MockStreamState::new(true);
            Arc::get_mut(&mut burst_st).unwrap().sync_deliver_on_begin = true;
            {
                let mut q = burst_st.pending_events.lock().unwrap();
                for _ in 0..(MAX_SYNC_PUMP_STEPS + 5) {
                    q.push_back(ME_MEDIA_SAMPLE);
                }
            }
            let burst_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&burst_st))
                .unwrap();
            let mut burst_remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(burst_ptr, cb_ptr, &mut burst_remote),
                S_OK
            );
            assert_eq!(burst_st.end_calls.load(Ordering::SeqCst), MAX_SYNC_PUMP_STEPS);
            let mut drained = 0usize;
            while com_call_slot(
                burst_remote,
                3,
                MF_EVENT_FLAG_NO_WAIT as u64,
                (&mut ev as *mut *mut c_void) as u64,
                0,
            ) == S_OK
            {
                let _ = com_call_slot(ev, 2, 0, 0, 0);
                drained += 1;
            }
            assert_eq!(drained, MAX_SYNC_PUMP_STEPS + 5);
            assert_eq!(call_shutdown(burst_remote), S_OK);
            assert_eq!(com_call_slot(burst_remote, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(burst_ptr, 2, 0, 0, 0), 0);

            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }

    #[test]
    fn foreign_final_release_defers_nonagile_source_to_sta_teardown() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let sta = ComScope::enter(COINIT_APARTMENTTHREADED);
            let stream = TEST_STREAMS.alloc(mock_stream_vtable(), MockStreamState::new(false)).unwrap();
            let callback = TEST_CALLBACKS.alloc(mock_cb_vtable(), MockCallbackState::new(false)).unwrap();
            let mut remote = null_mut();
            assert_eq!(MFCreateSequencerSourceRemoteStream(stream, callback, &mut remote), S_OK);
            let addr = remote as usize;
            std::thread::spawn(move || {
                let _mta = ComScope::enter(COINIT_MULTITHREADED);
                assert_eq!(call_shutdown(addr as *mut c_void), RPC_E_WRONG_THREAD);
                assert_eq!(com_call_slot(addr as *mut c_void, 2, 0, 0, 0), 0);
            }).join().unwrap();
            assert_eq!(com_call_slot(stream, 2, 0, 0, 0), 1);
            assert_eq!(com_call_slot(callback, 2, 0, 0, 0), 1);
            drop(sta);
            assert!(TEST_STREAMS.pin(stream).is_none());
            assert!(TEST_CALLBACKS.pin(callback).is_none());
        }
    }

    #[test]
    fn sta_apartment_affinity_and_git_enforcement() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Run on a dedicated STA thread so we do not perturb the test runner's main thread.
            std::thread::spawn(|| {
                let _sta = ComScope::enter(COINIT_APARTMENTTHREADED);

                // Non-agile STA stream + callback: works on owning STA, rejects cross-apartment MTA.
                let sta_stream_st = MockStreamState::new(false);
                let sta_cb_st = MockCallbackState::new(false);
                let sta_stream = TEST_STREAMS
                    .alloc(mock_stream_vtable(), Arc::clone(&sta_stream_st))
                    .unwrap();
                let sta_cb = TEST_CALLBACKS
                    .alloc(mock_cb_vtable(), Arc::clone(&sta_cb_st))
                    .unwrap();

                let mut remote: *mut c_void = null_mut();
                assert_eq!(
                    MFCreateSequencerSourceRemoteStream(sta_stream, sta_cb, &mut remote),
                    S_OK
                );

                // Same STA: RequestSample and TranslateEvent both succeed.
                assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);
                assert!(sta_stream_st.fire_event(ME_TEST_CUSTOM));
                assert_eq!(sta_cb_st.calls.load(Ordering::SeqCst), 1);
                let mut ev: *mut c_void = null_mut();
                assert_eq!(
                    com_call_slot(
                        remote,
                        3,
                        MF_EVENT_FLAG_NO_WAIT as u64,
                        (&mut ev as *mut *mut c_void) as u64,
                        0
                    ),
                    S_OK
                );
                let _ = com_call_slot(ev, 2, 0, 0, 0);

                // Cross-apartment MTA thread: RequestSample rejected with RPC_E_WRONG_THREAD.
                let remote_addr = remote as usize;
                let wrong_hr = std::thread::spawn(move || {
                    let _mta = ComScope::enter(COINIT_MULTITHREADED);
                    com_call_slot(remote_addr as *mut c_void, 9, 0, 0, 0)
                })
                .join()
                .unwrap();
                assert_eq!(wrong_hr, RPC_E_WRONG_THREAD);

                // Agile stream + NON-agile STA callback: GIT rejects TranslateEvent on MTA thread.
                let mixed_stream_st = MockStreamState::new(true);
                let mixed_cb_st = MockCallbackState::new(false);
                let mixed_stream = TEST_STREAMS
                    .alloc(mock_stream_vtable(), Arc::clone(&mixed_stream_st))
                    .unwrap();
                let mixed_cb = TEST_CALLBACKS
                    .alloc(mock_cb_vtable(), Arc::clone(&mixed_cb_st))
                    .unwrap();
                let mut mixed_remote: *mut c_void = null_mut();
                assert_eq!(
                    MFCreateSequencerSourceRemoteStream(mixed_stream, mixed_cb, &mut mixed_remote),
                    S_OK
                );
                let mixed_st_clone = Arc::clone(&mixed_stream_st);
                std::thread::spawn(move || {
                    let _mta = ComScope::enter(COINIT_MULTITHREADED);
                    assert!(mixed_st_clone.fire_event(ME_TEST_CUSTOM));
                })
                .join()
                .unwrap();
                // GIT rejected cross-apartment non-agile STA callback; TranslateEvent never ran.
                assert_eq!(mixed_cb_st.calls.load(Ordering::SeqCst), 0);
                assert_eq!(call_shutdown(mixed_remote), S_OK);
                assert_eq!(com_call_slot(mixed_remote, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(mixed_stream, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(mixed_cb, 2, 0, 0, 0), 0);

                // Agile stream + agile callback created in STA: allowed across MTA worker thread.
                let agile_stream_st = MockStreamState::new(true);
                let agile_cb_st = MockCallbackState::new(true);
                let agile_stream = TEST_STREAMS
                    .alloc(mock_stream_vtable(), Arc::clone(&agile_stream_st))
                    .unwrap();
                let agile_cb = TEST_CALLBACKS
                    .alloc(mock_cb_vtable(), Arc::clone(&agile_cb_st))
                    .unwrap();
                let mut agile_remote: *mut c_void = null_mut();
                assert_eq!(
                    MFCreateSequencerSourceRemoteStream(agile_stream, agile_cb, &mut agile_remote),
                    S_OK
                );
                let agile_addr = agile_remote as usize;
                let agile_st_clone = Arc::clone(&agile_stream_st);
                let cross_hr = std::thread::spawn(move || {
                    let _mta = ComScope::enter(COINIT_MULTITHREADED);
                    let req_hr = com_call_slot(agile_addr as *mut c_void, 9, 0, 0, 0);
                    assert!(agile_st_clone.fire_event(ME_TEST_CUSTOM));
                    req_hr
                })
                .join()
                .unwrap();
                assert_eq!(cross_hr, S_OK);
                assert_eq!(agile_cb_st.calls.load(Ordering::SeqCst), 1);

                assert_eq!(call_shutdown(agile_remote), S_OK);
                assert_eq!(com_call_slot(agile_remote, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(agile_stream, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(agile_cb, 2, 0, 0, 0), 0);

                assert_eq!(call_shutdown(remote), S_OK);
                assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(sta_stream, 2, 0, 0, 0), 0);
                assert_eq!(com_call_slot(sta_cb, 2, 0, 0, 0), 0);
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn request_sample_token_add_ref_reentrancy_bound_refs_and_credits() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let stream_st = MockStreamState::new(true);
            let cb_st = MockCallbackState::new(true);
            let token_st = TokenState::new();
            let stream_ptr = TEST_STREAMS
                .alloc(mock_stream_vtable(), Arc::clone(&stream_st))
                .unwrap();
            let cb_ptr = TEST_CALLBACKS.alloc(mock_cb_vtable(), cb_st).unwrap();
            let token_ptr = TEST_TOKENS
                .alloc(token_vtable(), Arc::clone(&token_st))
                .unwrap();

            let mut remote: *mut c_void = null_mut();
            assert_eq!(
                MFCreateSequencerSourceRemoteStream(stream_ptr, cb_ptr, &mut remote),
                S_OK
            );

            // 1. Recursively call RequestSample on the same remote inside token->AddRef().
            token_st
                .reentrant_remote
                .store(remote as u64, Ordering::SeqCst);
            assert_eq!(com_call_slot(remote, 9, token_ptr as u64, 0, 0), S_OK);

            // 16-inflight cap stops the 17th nested RequestSample before token->AddRef().
            assert_eq!(
                token_st.peak_add_ref_depth.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(token_st.active_add_ref_depth.load(Ordering::SeqCst), 0);
            assert_eq!(
                token_st.add_ref_calls.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(
                token_st.release_calls.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(
                token_st.reentrant_attempts.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(
                token_st.reentrant_ok.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS - 1
            );
            assert_eq!(token_st.reentrant_rejections.load(Ordering::SeqCst), 1);
            assert_eq!(
                token_st.reentrant_last_hr.load(Ordering::SeqCst),
                MF_E_NOTACCEPTING
            );
            assert_eq!(
                stream_st.request_calls.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(stream_st.last_token.load(Ordering::SeqCst), token_ptr as u64);

            {
                let (_, remote_state) = LIVE_REMOTE_STREAMS.pin(remote, IFACE_STREAM).unwrap();
                let inner = remote_state.inner.lock().unwrap();
                assert_eq!(inner.in_flight_requests, 0);
                assert_eq!(inner.pending_sample_requests.len(), MAX_IN_FLIGHT_REQUESTS);
            }

            // 2. Prove no pending-credit leak: exactly MAX_PENDING - 16 more requests succeed.
            token_st.reentrant_remote.store(0, Ordering::SeqCst);
            for _ in MAX_IN_FLIGHT_REQUESTS..MAX_PENDING_SAMPLE_REQUESTS {
                assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);
            }
            assert_eq!(com_call_slot(remote, 9, 0, 0, 0), MF_E_NOTACCEPTING);

            // Reset pending credits via ME_END_OF_STREAM and verify a second recursive burst
            // still reaches full 16-inflight depth (no in-flight leak) and balances refs when
            // only 3 pending credits remain.
            assert!(stream_st.fire_event(ME_END_OF_STREAM));
            let mut ev: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    remote,
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    (&mut ev as *mut *mut c_void) as u64,
                    0
                ),
                S_OK
            );
            let _ = com_call_slot(ev, 2, 0, 0, 0);

            const REMAINING_CREDITS: usize = 3;
            for _ in 0..(MAX_PENDING_SAMPLE_REQUESTS - REMAINING_CREDITS) {
                assert_eq!(com_call_slot(remote, 9, 0, 0, 0), S_OK);
            }
            let before_reqs = stream_st.request_calls.load(Ordering::SeqCst);
            let before_add_refs = token_st.add_ref_calls.load(Ordering::SeqCst);
            let before_releases = token_st.release_calls.load(Ordering::SeqCst);
            let before_ok = token_st.reentrant_ok.load(Ordering::SeqCst);
            let before_rejects = token_st.reentrant_rejections.load(Ordering::SeqCst);
            token_st.peak_add_ref_depth.store(0, Ordering::SeqCst);
            token_st.reentrant_last_hr.store(S_OK, Ordering::SeqCst);
            token_st
                .reentrant_remote
                .store(remote as u64, Ordering::SeqCst);

            assert_eq!(
                com_call_slot(remote, 9, token_ptr as u64, 0, 0),
                MF_E_NOTACCEPTING
            );
            token_st.reentrant_remote.store(0, Ordering::SeqCst);

            assert_eq!(
                token_st.peak_add_ref_depth.load(Ordering::SeqCst),
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(token_st.active_add_ref_depth.load(Ordering::SeqCst), 0);
            assert_eq!(
                token_st.add_ref_calls.load(Ordering::SeqCst) - before_add_refs,
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(
                token_st.release_calls.load(Ordering::SeqCst) - before_releases,
                MAX_IN_FLIGHT_REQUESTS
            );
            assert_eq!(
                token_st.add_ref_calls.load(Ordering::SeqCst),
                token_st.release_calls.load(Ordering::SeqCst)
            );
            assert_eq!(
                token_st.reentrant_ok.load(Ordering::SeqCst) - before_ok,
                REMAINING_CREDITS
            );
            assert_eq!(
                token_st.reentrant_rejections.load(Ordering::SeqCst) - before_rejects,
                MAX_IN_FLIGHT_REQUESTS - REMAINING_CREDITS
            );
            assert_eq!(
                token_st.reentrant_last_hr.load(Ordering::SeqCst),
                MF_E_NOTACCEPTING
            );
            assert_eq!(
                stream_st.request_calls.load(Ordering::SeqCst) - before_reqs,
                REMAINING_CREDITS
            );

            {
                let (_, remote_state) = LIVE_REMOTE_STREAMS.pin(remote, IFACE_STREAM).unwrap();
                let inner = remote_state.inner.lock().unwrap();
                assert_eq!(inner.in_flight_requests, 0);
                assert_eq!(inner.pending_sample_requests.len(), MAX_PENDING_SAMPLE_REQUESTS);
            }

            // 3. Clean shutdown and balanced final COM releases (all drop to refcount 0).
            assert_eq!(call_shutdown(remote), S_OK);
            assert_eq!(com_call_slot(token_ptr, 2, 0, 0, 0), 0);
            assert_eq!(
                token_st.release_calls.load(Ordering::SeqCst),
                token_st.add_ref_calls.load(Ordering::SeqCst) + 1
            );
            assert_eq!(com_call_slot(remote, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(stream_ptr, 2, 0, 0, 0), 0);
            assert_eq!(com_call_slot(cb_ptr, 2, 0, 0, 0), 0);
        }
    }
}
