//! Retail-verified ASF Media Foundation byte-stream plugin factory for `mf.dll`:
//! - `MFCreateASFByteStreamPlugin` (`CLSID_AsfByteStreamPlugin` ->
//!   `IMFByteStreamHandler`) delegating ASF parsing, resolution, and probe
//!   bounds to the shared existing `mfasfsrcsnk::MFCreateASFByteStreamHandler`
//!   and `mfplat` async/byte-stream providers behind private live-owned COM
//!   tables, bounded allocations, checked unaligned guest memory, and
//!   per-reentry callback/stream vtable revalidation.
//!
//! # Static factual ABI evidence
//! - Retail x64 `mf.dll` 10.0.26100.1, SHA-256
//!   `e2514edf35f3e3b627b7688b68258c52557a994849ca5155c5dba1e61f629bf0`:
//!   #12 at RVA 0x21300 passes RCX and RDX as the last two arguments of
//!   CoCreateInstance with the ASF class at RVA 0x5b7b8. Build 19041.1
//!   uses the same contract at RVA 0x2cd70. This local provider supplies
//!   the byte-stream handler, not the secondary IMFAttributes interface.
//! - Retail x86 `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`, SHA-256
//!   `0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`,
//!   CodeView `mf.pdb` `443EB1E751D45045C08AE7BD1B4E39FB1`):
//!   - Export ord `#12` `MFCreateASFByteStreamPlugin` (RVA `0x42900`, `retl $0x8`):
//!     `HRESULT WINAPI MFCreateASFByteStreamPlugin(REFIID riid, LPVOID *ppvHandler);`
//!   - Disassembly (`0x10042900..0x1004291d`): calls delay-loaded
//!     `api-ms-win-core-com-l1-1-0.dll!CoCreateInstance` (`0x10069094`) with
//!     `rclsid = &CLSID_AsfByteStreamPlugin` (`0x10003fd4` =
//!     `{41457294-644c-4298-a28a-bd69f2c0cf3b}`), `pUnkOuter = NULL`,
//!     `dwClsContext = CLSCTX_INPROC_SERVER (1)`, `riid`, `ppvHandler` —
//!     matching the exact wrapper pattern of `MFCreateMP3ByteStreamPlugin`
//!     (RVA `0x42d30`), `MFCreateSAMIByteStreamPlugin` (RVA `0x43220`), and
//!     `MFCreateUrlmonSchemePlugin` (RVA `0x432a0`).
//! - Retail x64 `combase.dll` (SHA-256
//!   `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - `CoCreateInstance` (`0x180056fa0`): null `ppv` (`0x180056fd5..0x180057247`)
//!     returns `E_INVALIDARG` (`0x80070057`).
//! - Windows SDK `mfidl.h` and Wine 12.0-rc2 `dlls/mfasfsrcsnk/mfasfsrcsnk.{idl,c}`:
//!   - `CLSID_AsfByteStreamPlugin = {41457294-644c-4298-a28a-bd69f2c0cf3b}`
//!     exposes `IID_IUnknown` and `IID_IMFByteStreamHandler`
//!     (`{bb420aa4-765b-4a1f-91fe-d6a8a143924c}`, 7-slot COM vtable).
//!   - Shared `mfasfsrcsnk::MFCreateASFByteStreamHandler` parses seekable ASF
//!     headers/packets via `mfasfsrcsnk::open_asf_stream` and exposes genuine
//!     `IMFMediaSource` / `IMFMediaStream` objects over `mfplat` byte streams.
//! - Security boundary: strictly local seekable `IMFByteStream` parsing only;
//!   zero network access; remote URL schemes and UNC/remote authorities passed
//!   as optional `pwszURL` hints are rejected with `MF_E_UNSUPPORTED_SCHEME`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::private::PrivateComTable;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::com::{
    com_call_slot, com_call_slot_raw, register_vtable_once, ComPtr, Guid, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mfasfsrcsnk::{IID_IMFByteStreamHandler, MFCreateASFByteStreamHandler};
use crate::misc::mferror::{
    MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_INVALIDREQUEST, MF_E_OPERATION_CANCELLED,
    MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNEXPECTED, MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::{
    async_extension, create_leased_result, pin_native_result, result_targets, StateLease,
};
use crate::misc::mfplat::{IID_IMFAsyncCallback, MFInvokeCallback, E_UNEXPECTED};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_OK,
};

use super::{check_hr, receive_com};

// ============================================================================
// Constants & Bounded Resource Limits
// ============================================================================

// Source resolver flags (`mfidl.h`).
const MF_RESOLUTION_MEDIASOURCE: u32 = 0x0000_0001;
const MF_RESOLUTION_BYTESTREAM: u32 = 0x0000_0002;
const MF_RESOLUTION_IGNORE_EXTENSION: u32 = 0x0000_0010;
const MF_RESOLUTION_KEEP_ALIVE: u32 = 0x0000_0020;

// `MF_OBJECT_TYPE` values (`mfidl.h`).
const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MF_OBJECT_INVALID: u32 = 2;

// `IMFByteStream` capability flags (`mfobjects.idl`).
const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;

// Async operation phases.
const PHASE_REQUESTED: u8 = 0;
const PHASE_CANCELLED: u8 = 1;
const PHASE_COMPLETED: u8 = 2;

const MAX_URL_CHARS: usize = 32_768;
const MAX_LIVE_PLUGINS: usize = 1024;
const MAX_LIVE_COOKIES: usize = 1024;
const MAX_LIVE_BRIDGES: usize = 1024;
const MAX_LIVE_GUARDED_STREAMS: usize = 1024;
const MAX_PENDING_ASYNC_OPS: usize = 256;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

// ============================================================================
// Private Allocation Identities & Guest-Isolated COM Object Registries
// ============================================================================

static LIVE_ASF_PLUGINS: LazyLock<PrivateComTable<AsfPluginState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PLUGINS));
static LIVE_CANCEL_COOKIES: LazyLock<PrivateComTable<CancelCookieState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_COOKIES));
static LIVE_BRIDGE_CALLBACKS: LazyLock<PrivateComTable<BridgeJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_BRIDGES));
static LIVE_DELIVERIES: LazyLock<PrivateComTable<CheckedDelivery>> =
    LazyLock::new(|| PrivateComTable::new(MAX_PENDING_ASYNC_OPS));
static LIVE_GUARDED_STREAMS: LazyLock<PrivateComTable<GuardedStreamState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_GUARDED_STREAMS));

// ============================================================================
// Checked Guest Memory, URL Hint Boundary & Callback Revalidation Helpers
// ============================================================================

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_ASF_PLUGINS.overlaps_any(addr, len)
        || LIVE_CANCEL_COOKIES.overlaps_any(addr, len)
        || LIVE_BRIDGE_CALLBACKS.overlaps_any(addr, len)
        || LIVE_DELIVERIES.overlaps_any(addr, len)
        || LIVE_GUARDED_STREAMS.overlaps_any(addr, len)
}

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn readable_bytes(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable(ptr) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn write_checked<T>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if !writable_guest(ptr) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(value);
    Ok(())
}

unsafe fn read_guest_wide(ptr: *const u16, max_units: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    read_terminated_text(ptr as usize, true, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS | err::ERROR_INVALID_ADDRESS => E_POINTER,
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        _ => E_INVALIDARG,
    })
}

fn reject_network_url_hint(url: &str) -> Result<(), HRESULT> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }
    let bytes = trimmed.as_bytes();
    let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if is_drive {
        return Ok(());
    }
    if let Some(colon) = trimmed.find(':') {
        let prefix = &trimmed[..colon];
        if !prefix.is_empty()
            && !prefix.contains('/')
            && !prefix.contains('\\')
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            if !prefix.eq_ignore_ascii_case("file") {
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
            let after = &trimmed[colon + 1..];
            if let Some(rest) = after
                .strip_prefix("//")
                .or_else(|| after.strip_prefix(r"\\"))
            {
                let starts_triple_slash = (rest.starts_with('/') || rest.starts_with('\\'))
                    && rest
                        .get(1..)
                        .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'));
                let starts_localhost = rest.get(..10).is_some_and(|s| {
                    s[..9].eq_ignore_ascii_case("localhost")
                        && matches!(s.as_bytes()[9], b'/' | b'\\')
                        && rest
                            .get(10..)
                            .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'))
                });
                let starts_drive = rest.len() >= 2
                    && rest.as_bytes()[0].is_ascii_alphabetic()
                    && rest.as_bytes()[1] == b':';
                if !starts_triple_slash && !starts_localhost && !starts_drive {
                    return Err(MF_E_UNSUPPORTED_SCHEME);
                }
            }
        }
    }
    Ok(())
}

pub(super) unsafe fn is_own_com_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_ASF_PLUGINS.contains(addr)
        || LIVE_CANCEL_COOKIES.contains(addr)
        || LIVE_BRIDGE_CALLBACKS.contains(addr)
        || LIVE_DELIVERIES.contains(addr)
        || LIVE_GUARDED_STREAMS.contains(addr)
        || super::nsc234::is_lpcm_object(addr)
        || crate::misc::mfplat::async_work::is_live_native_result(obj)
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == asf_plugin_vtable()
            || vt == cancel_cookie_vtable()
            || vt == bridge_cb_vtable()
            || vt == delivery_vtable()
            || vt == guarded_bs_vtable()
        {
            return true;
        }
    }
    false
}

unsafe fn validate_unknown_slots(obj: *mut c_void) -> Result<usize, HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    let add_ref_fn = validated_com_method(obj, 1)?;
    validated_com_method(obj, 2)?;
    Ok(add_ref_fn)
}

unsafe fn validate_optional_unknown(obj: *mut c_void) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Ok(());
    }
    let _ = validate_unknown_slots(obj)?;
    Ok(())
}

unsafe fn validate_async_callback(callback: *mut c_void) -> Result<usize, HRESULT> {
    if callback.is_null() {
        return Err(E_POINTER);
    }
    let add_ref_fn = validated_com_method(callback, 1)?;
    for slot in [2usize, 3, 4] {
        validated_com_method(callback, slot)?;
    }
    if is_own_com_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(add_ref_fn)
}

unsafe fn validate_byte_stream_slots(stream: *mut c_void) -> Result<(), HRESULT> {
    if stream.is_null() {
        return Err(E_POINTER);
    }
    if is_own_com_object(stream) {
        return Err(E_INVALIDARG);
    }
    for slot in [0usize, 1, 2, 3, 4, 6, 7, 9] {
        validated_com_method(stream, slot)?;
    }
    Ok(())
}

unsafe fn safe_release_guest_com(ptr: *mut c_void) {
    if !ptr.is_null() {
        if let Ok(release_fn) = validated_com_method(ptr, 2) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// Owned reference to a guest COM object with pre- and post-reentry vtable
/// validation and re-validated `Release` on drop.
struct GuestComRef(*mut c_void);

unsafe impl Send for GuestComRef {}
unsafe impl Sync for GuestComRef {}

impl GuestComRef {
    unsafe fn retain_callback(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref_fn = validate_async_callback(ptr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_async_callback(ptr)?;
        Ok(guard)
    }

    unsafe fn retain_unknown(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref_fn = validate_unknown_slots(ptr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_unknown_slots(ptr)?;
        Ok(guard)
    }

    unsafe fn query_byte_stream(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if is_own_com_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let qi_fn = validated_com_method(ptr, 0)?;
        let mut bs_out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi_fn,
            ptr as u64,
            (&IID_IMFByteStream as *const Guid) as u64,
            (&mut bs_out as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if bs_out.is_null() {
            return Err(E_NOINTERFACE);
        }
        if is_own_com_object(bs_out) {
            return Err(E_INVALIDARG);
        }
        let guard = Self(bs_out);
        validate_byte_stream_slots(bs_out)?;
        Ok(guard)
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for GuestComRef {
    fn drop(&mut self) {
        unsafe {
            safe_release_guest_com(self.0);
        }
    }
}

impl StateLease for GuestComRef {
    fn as_unknown(&self) -> *mut c_void {
        self.as_ptr()
    }

    unsafe fn copy_to(&self, out: *mut *mut c_void) -> HRESULT {
        let copy = match Self::retain_unknown(self.as_ptr()) {
            Ok(copy) => copy,
            Err(hr) => return hr,
        };
        if write_checked(out, copy.as_ptr()).is_err() {
            return E_POINTER;
        }
        std::mem::forget(copy);
        S_OK
    }
}

pub(super) struct PendingAsyncPermit;

impl PendingAsyncPermit {
    pub(super) fn acquire() -> Result<Self, HRESULT> {
        PENDING_ASYNC_OPS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur < MAX_PENDING_ASYNC_OPS {
                    Some(cur + 1)
                } else {
                    None
                }
            })
            .map_err(|_| E_OUTOFMEMORY)?;
        Ok(Self)
    }
}

impl Drop for PendingAsyncPermit {
    fn drop(&mut self) {
        PENDING_ASYNC_OPS.fetch_sub(1, Ordering::AcqRel);
    }
}

// ============================================================================
// Checked `IMFByteStream` Proxy for Shared `mfasfsrcsnk` Provider
// ============================================================================

/// Wraps a validated caller `IMFByteStream` (`GuestComRef`) before passing it
/// into the shared `mfasfsrcsnk::MFCreateASFByteStreamHandler` / `mfplat`
/// `Reader`, so every subsequent vtable dispatch (both during ASF parsing and
/// during later `IMFMediaStream::RequestSample` reads) re-validates the exact
/// guest method slot and checks transfer bounds.
struct GuardedStreamState {
    inner: GuestComRef,
    /// One-shot cached capabilities (`(1 << 32) | caps`) consumed by the
    /// synchronous check inside `inner_handler::BeginCreateObject` so no
    /// guest code reenters between outer validation and `MFPutWorkItem`.
    initial_caps: AtomicU64,
}

unsafe fn invoke_bs_get_caps(bs: *mut c_void) -> Result<u32, HRESULT> {
    let f = validated_com_method(bs, 3)?;
    let mut caps = 0u32;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        (&mut caps as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    Ok(caps)
}

unsafe extern "win64" fn guarded_bs_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_GUARDED_STREAMS.query_interface(this, riid, ppv, &[IID_IMFByteStream], writable_guest)
}

unsafe extern "win64" fn guarded_bs_add_ref(this: *mut c_void) -> u32 {
    LIVE_GUARDED_STREAMS.add_ref(this)
}

unsafe extern "win64" fn guarded_bs_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_GUARDED_STREAMS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn guarded_bs_get_caps(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let cached = state.initial_caps.swap(0, Ordering::AcqRel);
    if (cached >> 32) != 0 {
        out.write_unaligned(cached as u32);
        return S_OK;
    }
    match invoke_bs_get_caps(state.inner.as_ptr()) {
        Ok(caps) => {
            out.write_unaligned(caps);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn guarded_bs_get_length(this: *mut c_void, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let bs = state.inner.as_ptr();
    let f = match validated_com_method(bs, 4) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut len = 0u64;
    let hr = crate::call_guest8(
        f,
        bs as u64,
        (&mut len as *mut u64) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 {
        out.write_unaligned(len);
    }
    hr
}

unsafe extern "win64" fn guarded_bs_set_length(_this: *mut c_void, _len: u64) -> HRESULT {
    MF_E_INVALIDREQUEST
}

unsafe extern "win64" fn guarded_bs_get_pos(this: *mut c_void, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let bs = state.inner.as_ptr();
    let f = match validated_com_method(bs, 6) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut pos = 0u64;
    let hr = crate::call_guest8(
        f,
        bs as u64,
        (&mut pos as *mut u64) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 {
        out.write_unaligned(pos);
    }
    hr
}

unsafe extern "win64" fn guarded_bs_set_pos(this: *mut c_void, pos: u64) -> HRESULT {
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let bs = state.inner.as_ptr();
    let f = match validated_com_method(bs, 7) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    crate::call_guest8(f, bs as u64, pos, 0, 0, 0, 0, 0, 0) as HRESULT
}

unsafe extern "win64" fn guarded_bs_is_eos(this: *mut c_void, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let bs = state.inner.as_ptr();
    let f = match validated_com_method(bs, 8) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut eos: BOOL = 0;
    let hr = crate::call_guest8(
        f,
        bs as u64,
        (&mut eos as *mut BOOL) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 {
        out.write_unaligned(eos);
    }
    hr
}

unsafe extern "win64" fn guarded_bs_read(
    this: *mut c_void,
    pb: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if pcb_read.is_null() || (cb != 0 && pb.is_null()) {
        return E_POINTER;
    }
    pcb_read.write_unaligned(0);
    let Some(state) = LIVE_GUARDED_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let bs = state.inner.as_ptr();
    let f = match validated_com_method(bs, 9) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut got = 0u32;
    let hr = crate::call_guest8(
        f,
        bs as u64,
        pb as u64,
        cb as u64,
        (&mut got as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if got > cb {
        return E_FAIL;
    }
    pcb_read.write_unaligned(got);
    S_OK
}

unsafe extern "win64" fn guarded_bs_notimpl_async(
    _this: *mut c_void,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn guarded_bs_notimpl_2(_this: *mut c_void, _a: usize, _b: usize) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn guarded_bs_write_denied(
    _this: *mut c_void,
    _pb: *const u8,
    _cb: u32,
    _pcb_written: *mut u32,
) -> HRESULT {
    MF_E_INVALIDREQUEST
}

unsafe extern "win64" fn guarded_bs_notimpl_0(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn guarded_bs_close(this: *mut c_void) -> HRESULT {
    if LIVE_GUARDED_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

fn guarded_bs_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            guarded_bs_qi as *const () as usize,
            guarded_bs_add_ref as *const () as usize,
            guarded_bs_release as *const () as usize,
            guarded_bs_get_caps as *const () as usize,
            guarded_bs_get_length as *const () as usize,
            guarded_bs_set_length as *const () as usize,
            guarded_bs_get_pos as *const () as usize,
            guarded_bs_set_pos as *const () as usize,
            guarded_bs_is_eos as *const () as usize,
            guarded_bs_read as *const () as usize,
            guarded_bs_notimpl_async as *const () as usize,
            guarded_bs_notimpl_2 as *const () as usize,
            guarded_bs_write_denied as *const () as usize,
            guarded_bs_notimpl_async as *const () as usize,
            guarded_bs_notimpl_2 as *const () as usize,
            guarded_bs_notimpl_async as *const () as usize,
            guarded_bs_notimpl_0 as *const () as usize,
            guarded_bs_close as *const () as usize,
        ]
    })
}

// ============================================================================
// Plugin State, Cancel Cookie, Async Bridge & Completion
// ============================================================================

struct AsfPluginState {
    owner_id: u64,
    /// Shared `mfasfsrcsnk::MFCreateASFByteStreamHandler` instance.
    inner_handler: ComPtr,
}

struct Progress {
    phase: AtomicU8,
    inner_cookie: Mutex<Option<ComPtr>>,
}

struct CancelCookieState {
    owner_id: u64,
    progress: Arc<Progress>,
}

struct ResolvedObject {
    kind: u32,
    object: Option<ComPtr>,
}

impl Drop for ResolvedObject {
    fn drop(&mut self) {
        // EndCreateObject transfers shutdown responsibility to the caller.
        // All other paths, including an unclaimed completion, are ours.
        if let Some(source) = &self.object {
            unsafe {
                com_call_slot(source.as_ptr(), 12, 0, 0, 0);
            }
        }
    }
}

struct Completion {
    owner_id: u64,
    output: Mutex<Option<Result<ResolvedObject, HRESULT>>>,
}

struct BridgeJob {
    owner_id: u64,
    inner_handler: ComPtr,
    progress: Arc<Progress>,
    delivery: Arc<CheckedDelivery>,
    _props: Option<GuestComRef>,
}

/// Shared by local byte-stream handlers. The queue sees a native callback
/// while GetState and GetStateNoAddRef still return the guest's identity.
pub(super) struct CheckedDelivery {
    in_params: AtomicBool,
    delivered: AtomicBool,
    callback: GuestComRef,
    state: Option<Arc<GuestComRef>>,
    _permit: PendingAsyncPermit,
}

// Reject reentry rather than holding a mutex across a guest call.
pub(super) struct InFlight<'a>(&'a AtomicBool);

impl<'a> InFlight<'a> {
    pub(super) fn enter(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok().map(|_| Self(flag))
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

// --- Cancel Cookie IUnknown (3 slots) ---

unsafe extern "win64" fn cancel_cookie_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_CANCEL_COOKIES.query_interface(this, riid, ppv, &[], writable_guest)
}

unsafe extern "win64" fn cancel_cookie_add_ref(this: *mut c_void) -> u32 {
    LIVE_CANCEL_COOKIES.add_ref(this)
}

unsafe extern "win64" fn cancel_cookie_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_CANCEL_COOKIES.release(this);
    drop(dropped);
    refs
}

fn cancel_cookie_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cancel_cookie_qi as *const () as usize,
            cancel_cookie_add_ref as *const () as usize,
            cancel_cookie_release as *const () as usize,
        ]
    })
}

// --- Internal IMFAsyncCallback Bridge (5 slots) ---

unsafe extern "win64" fn bridge_cb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_BRIDGE_CALLBACKS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback], writable_guest)
}

unsafe extern "win64" fn bridge_cb_add_ref(this: *mut c_void) -> u32 {
    LIVE_BRIDGE_CALLBACKS.add_ref(this)
}

unsafe extern "win64" fn bridge_cb_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_BRIDGE_CALLBACKS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn bridge_cb_get_params(
    this: *mut c_void,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    if LIVE_BRIDGE_CALLBACKS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn bridge_cb_invoke(this: *mut c_void, inner_result: *mut c_void) -> HRESULT {
    let Some(job) = LIVE_BRIDGE_CALLBACKS.pin(this) else {
        return E_INVALIDARG;
    };
    if inner_result.is_null() {
        return E_POINTER;
    }

    // Harvest the real resolution result from the shared `mfasfsrcsnk` handler.
    let mut obj_type: u32 = MF_OBJECT_INVALID;
    let mut obj_raw: *mut c_void = null_mut();
    let end_hr = com_call_slot(
        job.inner_handler.as_ptr(),
        4,
        inner_result as u64,
        (&mut obj_type as *mut u32) as u64,
        (&mut obj_raw as *mut *mut c_void) as u64,
    );
    let mut output: Result<ResolvedObject, HRESULT> = if end_hr < 0 {
        if let Some(leaked) = ComPtr::from_raw(obj_raw) {
            drop(leaked);
        }
        Err(end_hr)
    } else if let Some(object) = ComPtr::from_raw(obj_raw) {
        Ok(ResolvedObject {
            kind: if obj_type == MF_OBJECT_INVALID {
                MF_OBJECT_MEDIASOURCE
            } else {
                obj_type
            },
            object: Some(object),
        })
    } else {
        Err(E_UNEXPECTED)
    };

    // Reconcile completion against concurrent cancellation.
    let prev_phase = job.progress.phase.swap(PHASE_COMPLETED, Ordering::AcqRel);
    let inner_cookie = job
        .progress
        .inner_cookie
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(inner_cookie);

    match prev_phase {
        PHASE_CANCELLED => {
            output = Err(MF_E_OPERATION_CANCELLED);
        }
        PHASE_COMPLETED => return E_UNEXPECTED,
        _ => {}
    }

    let obj_ptr = output
        .as_ref()
        .ok()
        .and_then(|o| o.object.as_ref())
        .map_or(null_mut(), ComPtr::as_ptr);
    let status = output.as_ref().err().copied().unwrap_or(S_OK);
    let entry = Completion {
        owner_id: job.owner_id,
        output: Mutex::new(Some(output)),
    };
    job.delivery.invoke(obj_ptr, status, entry)
}

impl CheckedDelivery {
    pub(super) unsafe fn retain(
        callback: *mut c_void,
        state: *mut c_void,
        permit: PendingAsyncPermit,
    ) -> Result<Arc<Self>, HRESULT> {
        let callback = GuestComRef::retain_callback(callback)?;
        let state = if state.is_null() {
            None
        } else {
            Some(Arc::new(GuestComRef::retain_unknown(state)?))
        };
        Ok(Arc::new(Self {
            in_params: AtomicBool::new(false),
            delivered: AtomicBool::new(false),
            callback,
            state,
            _permit: permit,
        }))
    }

    pub(super) unsafe fn invoke(
        self: &Arc<Self>,
        obj_ptr: *mut c_void,
        status: HRESULT,
        entry: impl std::any::Any + Send + Sync,
    ) -> HRESULT {
        if validate_async_callback(self.callback.as_ptr()).is_err() {
            return E_POINTER;
        }
        let state = match &self.state {
            Some(st) => {
                if validate_unknown_slots(st.as_ptr()).is_err() {
                    return E_POINTER;
                }
                Some(st.clone() as Arc<dyn StateLease>)
            }
            None => None,
        };

        // The work queue retains only a native proxy, not a mutable guest
        // vtable. Its Arc keeps the operation permit through queued delivery.
        let proxy = match LIVE_DELIVERIES.alloc(delivery_vtable(), Arc::clone(self)) {
            Ok(ptr) => ptr,
            Err(hr) => return hr,
        };
        let mut res_raw: *mut c_void = null_mut();
        let hr = create_leased_result(obj_ptr, proxy, state, &mut res_raw);
        drop(LIVE_DELIVERIES.release(proxy));
        if hr < 0 {
            return hr;
        }
        let Some(async_res) = ComPtr::from_raw(res_raw) else {
            return E_UNEXPECTED;
        };
        if status < 0 {
            let _ = com_call_slot(async_res.as_ptr(), 5, status as u32 as u64, 0, 0);
        }
        let Some(ext) = async_extension(async_res.as_ptr()) else {
            return E_UNEXPECTED;
        };
        if ext.set(Box::new(entry)).is_err() {
            return E_UNEXPECTED;
        }

        MFInvokeCallback(async_res.as_ptr())
    }
}

unsafe extern "win64" fn delivery_qi(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    LIVE_DELIVERIES.query_interface(this, iid, out, &[IID_IMFAsyncCallback], writable_guest)
}

unsafe extern "win64" fn delivery_add_ref(this: *mut c_void) -> u32 {
    LIVE_DELIVERIES.add_ref(this)
}

unsafe extern "win64" fn delivery_release(this: *mut c_void) -> u32 {
    LIVE_DELIVERIES.release(this).0
}

unsafe extern "win64" fn delivery_params(
    this: *mut c_void,
    flags: *mut u32,
    queue: *mut u32,
) -> HRESULT {
    let Some(job) = LIVE_DELIVERIES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(_guard) = InFlight::enter(&job.in_params) else {
        return E_UNEXPECTED;
    };
    if !writable_guest(flags) || !writable_guest(queue)
        || spans_overlap(flags as usize, 4, queue as usize, 4)
    {
        return E_POINTER;
    }
    let cb = job.callback.as_ptr();
    if validate_async_callback(cb).is_err() {
        return E_POINTER;
    }
    let Ok(target) = validated_com_method(cb, 3) else {
        return E_POINTER;
    };
    crate::call_guest8(target, cb as u64, flags as u64, queue as u64, 0, 0, 0, 0, 0) as HRESULT
}

unsafe extern "win64" fn delivery_invoke(this: *mut c_void, result: *mut c_void) -> HRESULT {
    let Some(job) = LIVE_DELIVERIES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pin) = pin_native_result(result) else {
        return E_INVALIDARG;
    };
    if !result_targets(&pin, this) {
        return E_INVALIDARG;
    }
    let cb = job.callback.as_ptr();
    if validate_async_callback(cb).is_err()
        || job
            .state
            .as_ref()
            .is_some_and(|s| validate_unknown_slots(s.as_ptr()).is_err())
    {
        return E_POINTER;
    }
    let Ok(target) = validated_com_method(cb, 4) else {
        return E_POINTER;
    };
    if job.delivered.swap(true, Ordering::AcqRel) {
        return E_UNEXPECTED;
    }
    crate::call_guest8(target, cb as u64, result as u64, 0, 0, 0, 0, 0, 0) as HRESULT
}

fn delivery_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            delivery_qi as *const () as usize,
            delivery_add_ref as *const () as usize,
            delivery_release as *const () as usize,
            delivery_params as *const () as usize,
            delivery_invoke as *const () as usize,
        ]
    })
}

fn bridge_cb_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            bridge_cb_qi as *const () as usize,
            bridge_cb_add_ref as *const () as usize,
            bridge_cb_release as *const () as usize,
            bridge_cb_get_params as *const () as usize,
            bridge_cb_invoke as *const () as usize,
        ]
    })
}

// ============================================================================
// IMFByteStreamHandler (7-slot COM vtable)
// ============================================================================

unsafe extern "win64" fn asf_plugin_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_ASF_PLUGINS.query_interface(this, riid, ppv, &[IID_IMFByteStreamHandler], writable_guest)
}

unsafe extern "win64" fn asf_plugin_add_ref(this: *mut c_void) -> u32 {
    LIVE_ASF_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn asf_plugin_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_ASF_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn asf_plugin_begin_create_object(
    this: *mut c_void,
    p_byte_stream: *mut c_void,
    pwsz_url: *const u16,
    dw_flags: u32,
    p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_ASF_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if !pp_cancel_cookie.is_null() && write_checked(pp_cancel_cookie, null_mut()).is_err() {
        return E_POINTER;
    }
    if p_byte_stream.is_null() || p_callback.is_null() {
        return E_POINTER;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        == (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM)
        || (dw_flags & (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE))
            == (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE)
    {
        return MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        != MF_RESOLUTION_MEDIASOURCE
    {
        return E_INVALIDARG;
    }
    if !pwsz_url.is_null() {
        let url_str = match read_guest_wide(pwsz_url, MAX_URL_CHARS) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Err(hr) = reject_network_url_hint(&url_str) {
            return hr;
        }
    }
    if let Err(hr) = validate_async_callback(p_callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(p_props) {
        return hr;
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Query and validate caller's `IMFByteStream` and verify seekability before
    // retaining callback/state objects.
    let bs_ref = match GuestComRef::query_byte_stream(p_byte_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let initial_caps = match invoke_bs_get_caps(bs_ref.as_ptr()) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if (initial_caps & MFBYTESTREAM_IS_SEEKABLE) == 0 {
        return MF_E_BYTESTREAM_NOT_SEEKABLE;
    }
    if let Err(hr) = validate_byte_stream_slots(bs_ref.as_ptr()) {
        return hr;
    }

    // Retain guest COM arguments with post-reentry vtable validation after every call.
    let cb_ref = match GuestComRef::retain_callback(p_callback) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if let Err(hr) = validate_byte_stream_slots(bs_ref.as_ptr()) {
        return hr;
    }

    let state_ref = if punk_state.is_null() {
        None
    } else {
        if let Err(hr) = validate_optional_unknown(punk_state) {
            return hr;
        }
        let retained = match GuestComRef::retain_unknown(punk_state) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Err(hr) = validate_async_callback(cb_ref.as_ptr()) {
            return hr;
        }
        if let Err(hr) = validate_byte_stream_slots(bs_ref.as_ptr()) {
            return hr;
        }
        Some(Arc::new(retained))
    };

    let props_ref = if p_props.is_null() {
        None
    } else {
        if let Err(hr) = validate_optional_unknown(p_props) {
            return hr;
        }
        let retained = match GuestComRef::retain_unknown(p_props) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if let Err(hr) = validate_async_callback(cb_ref.as_ptr()) {
            return hr;
        }
        if let Err(hr) = validate_byte_stream_slots(bs_ref.as_ptr()) {
            return hr;
        }
        Some(retained)
    };

    // Re-validate `pp_cancel_cookie` AFTER all guest `QI` / `GetCapabilities` / `AddRef` reentry.
    if state_ref
        .as_ref()
        .is_some_and(|s| validate_unknown_slots(s.as_ptr()).is_err())
    {
        return E_POINTER;
    }
    if !pp_cancel_cookie.is_null() && !writable_guest(pp_cancel_cookie) {
        return E_POINTER;
    }

    let guarded_bs_raw = match LIVE_GUARDED_STREAMS.alloc(
        guarded_bs_vtable(),
        Arc::new(GuardedStreamState {
            inner: bs_ref,
            initial_caps: AtomicU64::new((1u64 << 32) | u64::from(initial_caps)),
        }),
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let progress = Arc::new(Progress {
        phase: AtomicU8::new(PHASE_REQUESTED),
        inner_cookie: Mutex::new(None),
    });

    let cookie_raw = if pp_cancel_cookie.is_null() {
        null_mut()
    } else {
        match LIVE_CANCEL_COOKIES.alloc(
            cancel_cookie_vtable(),
            Arc::new(CancelCookieState {
                owner_id: plugin.owner_id,
                progress: Arc::clone(&progress),
            }),
        ) {
            Ok(c) => c,
            Err(hr) => {
                let (_, dropped) = LIVE_GUARDED_STREAMS.release(guarded_bs_raw);
                drop(dropped);
                return hr;
            }
        }
    };

    let job = Arc::new(BridgeJob {
        owner_id: plugin.owner_id,
        inner_handler: plugin.inner_handler.clone(),
        progress: Arc::clone(&progress),
        delivery: Arc::new(CheckedDelivery {
            in_params: AtomicBool::new(false),
            delivered: AtomicBool::new(false),
            callback: cb_ref,
            state: state_ref,
            _permit: permit,
        }),
        _props: props_ref,
    });
    let bridge_raw = match LIVE_BRIDGE_CALLBACKS.alloc(bridge_cb_vtable(), job) {
        Ok(b) => b,
        Err(hr) => {
            if !cookie_raw.is_null() {
                drop(LIVE_CANCEL_COOKIES.revoke(cookie_raw));
            }
            let (_, dropped) = LIVE_GUARDED_STREAMS.release(guarded_bs_raw);
            drop(dropped);
            return hr;
        }
    };

    // Delegate the actual ASF parsing and async work queue dispatch to the
    // shared `mfasfsrcsnk::MFCreateASFByteStreamHandler` instance. Because
    // `guarded_bs_raw` answers the initial `GetCapabilities` check from
    // `initial_caps` and `bridge_raw` is native, no guest code reenters here.
    let mut inner_cookie_raw: *mut c_void = null_mut();
    let args = [
        guarded_bs_raw as u64,
        0u64,
        MF_RESOLUTION_MEDIASOURCE as u64,
        0u64,
        (&mut inner_cookie_raw as *mut *mut c_void) as u64,
        bridge_raw as u64,
        0u64,
    ];
    let hr = com_call_slot_raw(plugin.inner_handler.as_ptr(), 3, &args)
        .map_or(E_UNEXPECTED, |v| v as HRESULT);

    // Drop our local setup refs; the inner handler owns its own refs now.
    let (_, dropped_b) = LIVE_BRIDGE_CALLBACKS.release(bridge_raw);
    drop(dropped_b);
    let (_, dropped_s) = LIVE_GUARDED_STREAMS.release(guarded_bs_raw);
    drop(dropped_s);

    if hr < 0 {
        if let Some(ic) = ComPtr::from_raw(inner_cookie_raw) {
            drop(ic);
        }
        if !cookie_raw.is_null() {
            drop(LIVE_CANCEL_COOKIES.revoke(cookie_raw));
        }
        return hr;
    }

    if let Some(ic) = ComPtr::from_raw(inner_cookie_raw) {
        let mut cancel_now: Option<ComPtr> = None;
        let mut drop_now: Option<ComPtr> = None;
        {
            let mut slot = progress
                .inner_cookie
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match progress.phase.load(Ordering::Acquire) {
                PHASE_REQUESTED => *slot = Some(ic),
                PHASE_CANCELLED => cancel_now = Some(ic),
                _ => drop_now = Some(ic),
            }
        }
        drop(drop_now);
        if let Some(ic) = cancel_now {
            let _ = com_call_slot(plugin.inner_handler.as_ptr(), 5, ic.as_ptr() as u64, 0, 0);
            drop(ic);
        }
    }

    if !cookie_raw.is_null() && write_checked(pp_cancel_cookie, cookie_raw).is_err() {
        let _ = asf_plugin_cancel_object_creation(this, cookie_raw);
        drop(LIVE_CANCEL_COOKIES.release(cookie_raw));
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn asf_plugin_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_ASF_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    if !writable_guest(p_object_type) || !writable_guest(pp_object) {
        return E_POINTER;
    }
    if spans_overlap(p_object_type as usize, 4, pp_object as usize, 8)
        || spans_overlap(p_result as usize, 64, p_object_type as usize, 4)
        || spans_overlap(p_result as usize, 64, pp_object as usize, 8)
    {
        return E_INVALIDARG;
    }
    p_object_type.write_unaligned(MF_OBJECT_INVALID);
    pp_object.write_unaligned(null_mut());
    if p_result.is_null() {
        return E_POINTER;
    }

    let Some(pinned_result) = pin_native_result(p_result) else {
        return E_UNEXPECTED;
    };
    let Some(done) = async_extension(pinned_result.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<Completion>())
    else {
        return E_UNEXPECTED;
    };
    if done.owner_id != plugin.owner_id {
        return E_UNEXPECTED;
    }
    let entry = done.output.lock().unwrap_or_else(|e| e.into_inner()).take();
    match entry {
        Some(Ok(mut resolved)) => {
            if !writable_guest(p_object_type) || !writable_guest(pp_object) {
                return E_POINTER;
            }
            let Some(object) = resolved.object.take() else {
                return E_UNEXPECTED;
            };
            p_object_type.write_unaligned(resolved.kind);
            pp_object.write_unaligned(object.into_raw());
            S_OK
        }
        Some(Err(hr)) => hr,
        None => E_UNEXPECTED,
    }
}

unsafe extern "win64" fn asf_plugin_cancel_object_creation(
    this: *mut c_void,
    p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_ASF_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_cancel_cookie.is_null() {
        return E_POINTER;
    }
    let Some(cookie) = LIVE_CANCEL_COOKIES.pin(p_cancel_cookie) else {
        return E_UNEXPECTED;
    };
    if cookie.owner_id != plugin.owner_id {
        return E_UNEXPECTED;
    }
    match cookie.progress.phase.compare_exchange(
        PHASE_REQUESTED,
        PHASE_CANCELLED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => {
            let inner = cookie
                .progress
                .inner_cookie
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(ic) = inner {
                let _ = com_call_slot(plugin.inner_handler.as_ptr(), 5, ic.as_ptr() as u64, 0, 0);
                drop(ic);
            }
            S_OK
        }
        Err(_) => MF_E_UNEXPECTED,
    }
}

unsafe extern "win64" fn asf_plugin_get_max_bytes(
    this: *mut c_void,
    pqw_bytes: *mut u64,
) -> HRESULT {
    let Some(plugin) = LIVE_ASF_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if pqw_bytes.is_null() || !writable_guest(pqw_bytes) {
        return E_POINTER;
    }
    let mut max_bytes = 0u64;
    let hr = com_call_slot(
        plugin.inner_handler.as_ptr(),
        6,
        (&mut max_bytes as *mut u64) as u64,
        0,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if write_checked(pqw_bytes, max_bytes).is_err() {
        return E_POINTER;
    }
    S_OK
}

fn asf_plugin_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            asf_plugin_qi as *const () as usize,
            asf_plugin_add_ref as *const () as usize,
            asf_plugin_release as *const () as usize,
            asf_plugin_begin_create_object as *const () as usize,
            asf_plugin_end_create_object as *const () as usize,
            asf_plugin_cancel_object_creation as *const () as usize,
            asf_plugin_get_max_bytes as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Export (`mf.dll`)
// ============================================================================

/// `STDAPI MFCreateASFByteStreamPlugin(REFIID riid, LPVOID *ppvHandler);`
pub unsafe extern "win64" fn MFCreateASFByteStreamPlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppv_handler) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv_handler` in case they alias.
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv_handler.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv_handler.write_unaligned(null_mut());
    if iid != IID_IUnknown && iid != IID_IMFByteStreamHandler {
        return E_NOINTERFACE;
    }
    let inner_handler = match receive_com(|out| MFCreateASFByteStreamHandler(out)) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let state = Arc::new(AsfPluginState {
        owner_id: match NEXT_OWNER_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        {
            Ok(id) => id,
            Err(_) => return E_OUTOFMEMORY,
        },
        inner_handler,
    });
    let raw = match LIVE_ASF_PLUGINS.alloc(asf_plugin_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_handler, raw).is_err() {
        drop(LIVE_ASF_PLUGINS.revoke(raw));
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// Native Unit Tests (must remain at bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release};
    use crate::misc::mf::source_reader::MF_SOURCE_READER_FIRST_AUDIO_STREAM;
    use crate::misc::mf::tests::TestPlatform;
    use crate::misc::mf::IID_IMFMediaSource;
    use crate::misc::mfasfsrcsnk::{
        IID_IMFASFContentInfo, MFCreateASFMediaSink, MFCreateASFProfile,
    };
    use crate::misc::mferror::{
        MF_E_ASF_INVALIDDATA, MF_E_INVALID_STATE_TRANSITION, MF_E_SHUTDOWN,
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
    };
    use crate::misc::mfplat::{
        IID_IMFMediaEventGenerator, MFCreateMFByteStreamOnStream, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFInitMediaTypeFromWaveFormatEx,
    };
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    use crate::misc::ole32::{memory_stream, CreateStreamOnHGlobal};
    use crate::misc::wmasf::ASF_HEADER_OBJECT;
    use crate::types::{FALSE, TRUE};
    use std::ptr::null;
    use std::sync::atomic::AtomicU32;
    use std::sync::{mpsc, Condvar};
    use std::time::Duration;

    const PCM_WAVEFORMATEX: [u8; 18] = [
        1, 0, // PCM
        1, 0, // 1 channel
        0x40, 0x1f, 0, 0, // 8000 Hz
        0x80, 0x3e, 0, 0, // 16000 bytes/sec
        2, 0, // block align = 2
        16, 0, // 16-bit
        0, 0, // cbSize = 0
    ];

    unsafe fn build_valid_asf_stream(payload: &[u8]) -> ComPtr {
        let istream = receive_com(|out| CreateStreamOnHGlobal(null_mut(), TRUE, out)).unwrap();
        let bs = receive_com(|out| MFCreateMFByteStreamOnStream(istream.as_ptr(), out)).unwrap();
        let sink = receive_com(|out| MFCreateASFMediaSink(bs.as_ptr(), out)).unwrap();
        let ci = sink.query_interface(&IID_IMFASFContentInfo).unwrap();
        let profile = receive_com(|out| MFCreateASFProfile(out)).unwrap();
        let mt = receive_com(|out| MFCreateMediaType(out)).unwrap();
        assert_eq!(
            MFInitMediaTypeFromWaveFormatEx(
                mt.as_ptr(),
                PCM_WAVEFORMATEX.as_ptr(),
                PCM_WAVEFORMATEX.len() as u32,
            ),
            S_OK
        );
        let sc = receive_com(|out| {
            com_call_slot(profile.as_ptr(), 38, mt.as_usize() as u64, out as u64, 0)
        })
        .unwrap();
        assert_eq!(com_call_slot(sc.as_ptr(), 35, 1, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(profile.as_ptr(), 36, sc.as_usize() as u64, 0, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(ci.as_ptr(), 7, profile.as_usize() as u64, 0, 0),
            S_OK
        );

        let stream_sink =
            receive_com(|out| com_call_slot(sink.as_ptr(), 8, 1, out as u64, 0)).unwrap();
        let sample = receive_com(|out| MFCreateSample(out)).unwrap();
        let buf = receive_com(|out| MFCreateMemoryBuffer(payload.len() as u32, out)).unwrap();
        let mut locked: *mut u8 = null_mut();
        assert_eq!(
            com_call_slot(buf.as_ptr(), 3, (&mut locked as *mut *mut u8) as u64, 0, 0,),
            S_OK
        );
        std::ptr::copy_nonoverlapping(payload.as_ptr(), locked, payload.len());
        assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
        assert_eq!(
            com_call_slot(buf.as_ptr(), 6, payload.len() as u64, 0, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(sample.as_ptr(), 42, buf.as_usize() as u64, 0, 0),
            S_OK
        );
        assert_eq!(com_call_slot(sample.as_ptr(), 36, 0, 0, 0), S_OK);
        let duration_100ns = (payload.len() as u64 * 10_000_000) / 16_000;
        assert_eq!(
            com_call_slot(sample.as_ptr(), 38, duration_100ns, 0, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(stream_sink.as_ptr(), 10, sample.as_usize() as u64, 0, 0),
            S_OK
        );
        assert_eq!(com_call_slot(sink.as_ptr(), 12, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(sink.as_ptr(), 11, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(bs.as_ptr(), 7, 0, 0, 0), S_OK);
        bs
    }

    unsafe fn byte_stream_from_bytes(bytes: &[u8]) -> ComPtr {
        let istream = ComPtr::from_raw(memory_stream(bytes)).unwrap();
        receive_com(|out| MFCreateMFByteStreamOnStream(istream.as_ptr(), out)).unwrap()
    }

    #[repr(C)]
    struct TestCallback {
        _vtbl: *const usize,
        refs: AtomicU32,
        tx: Mutex<Option<mpsc::Sender<ComPtr>>>,
    }

    unsafe extern "win64" fn tcb_qi(
        this: *mut TestCallback,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let Some(iid) = Guid::read(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IMFAsyncCallback {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn tcb_add_ref(this: *mut TestCallback) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn tcb_release(this: *mut TestCallback) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn tcb_params(
        _this: *mut TestCallback,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tcb_invoke(this: *mut TestCallback, res: *mut c_void) -> HRESULT {
        if let Some(res) = ComPtr::retain(res) {
            if let Some(tx) = (*this).tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(res);
            }
        }
        S_OK
    }

    unsafe fn make_test_callback() -> (ComPtr, mpsc::Receiver<ComPtr>) {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                tcb_qi as *const () as usize,
                tcb_add_ref as *const () as usize,
                tcb_release as *const () as usize,
                tcb_params as *const () as usize,
                tcb_invoke as *const () as usize,
            ]
        });
        let (tx, rx) = mpsc::channel();
        let obj = Box::into_raw(Box::new(TestCallback {
            _vtbl: vtbl,
            refs: AtomicU32::new(1),
            tx: Mutex::new(Some(tx)),
        }));
        (ComPtr::from_raw(obj.cast()).unwrap(), rx)
    }

    #[repr(C)]
    struct CustomStream {
        _vtbl: *const usize,
        refs: AtomicU32,
        caps: u32,
        data: Vec<u8>,
        pos: Mutex<u64>,
        gate: Option<Arc<(Mutex<(bool, bool)>, Condvar)>>,
    }

    unsafe extern "win64" fn cs_qi(
        this: *mut CustomStream,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let Some(iid) = Guid::read(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IMFByteStream {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn cs_add_ref(this: *mut CustomStream) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn cs_release(this: *mut CustomStream) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn cs_caps(this: *mut CustomStream, out: *mut u32) -> HRESULT {
        out.write_unaligned((*this).caps);
        S_OK
    }

    unsafe extern "win64" fn cs_len(this: *mut CustomStream, out: *mut u64) -> HRESULT {
        out.write_unaligned((*this).data.len() as u64);
        S_OK
    }

    unsafe extern "win64" fn cs_set_len(_this: *mut CustomStream, _len: u64) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn cs_get_pos(this: *mut CustomStream, out: *mut u64) -> HRESULT {
        out.write_unaligned(*(*this).pos.lock().unwrap());
        S_OK
    }

    unsafe extern "win64" fn cs_set_pos(this: *mut CustomStream, pos: u64) -> HRESULT {
        *(*this).pos.lock().unwrap() = pos;
        S_OK
    }

    unsafe extern "win64" fn cs_is_eos(this: *mut CustomStream, out: *mut BOOL) -> HRESULT {
        let p = *(*this).pos.lock().unwrap();
        out.write_unaligned(if p >= (*this).data.len() as u64 {
            TRUE
        } else {
            FALSE
        });
        S_OK
    }

    unsafe extern "win64" fn cs_read(
        this: *mut CustomStream,
        pb: *mut u8,
        cb: u32,
        pcb_read: *mut u32,
    ) -> HRESULT {
        if let Some(gate) = &(*this).gate {
            let (lock, cv) = &**gate;
            let mut st = lock.lock().unwrap();
            st.0 = true;
            cv.notify_all();
            while !st.1 {
                st = cv.wait(st).unwrap();
            }
        }
        let mut pos = (*this).pos.lock().unwrap();
        let off = (*pos as usize).min((*this).data.len());
        let avail = ((*this).data.len() - off).min(cb as usize);
        if avail > 0 {
            std::ptr::copy_nonoverlapping((*this).data.as_ptr().add(off), pb, avail);
        }
        *pos = (off + avail) as u64;
        pcb_read.write_unaligned(avail as u32);
        S_OK
    }

    unsafe extern "win64" fn cs_notimpl() -> HRESULT {
        E_NOTIMPL
    }

    unsafe fn make_custom_stream(
        caps: u32,
        data: Vec<u8>,
        gate: Option<Arc<(Mutex<(bool, bool)>, Condvar)>>,
    ) -> ComPtr {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            let ni = cs_notimpl as *const () as usize;
            [
                cs_qi as *const () as usize,
                cs_add_ref as *const () as usize,
                cs_release as *const () as usize,
                cs_caps as *const () as usize,
                cs_len as *const () as usize,
                cs_set_len as *const () as usize,
                cs_get_pos as *const () as usize,
                cs_set_pos as *const () as usize,
                cs_is_eos as *const () as usize,
                cs_read as *const () as usize,
                ni,
                ni,
                ni,
                ni,
                ni,
                ni,
                ni,
                ni,
            ]
        });
        let obj = Box::into_raw(Box::new(CustomStream {
            _vtbl: vtbl,
            refs: AtomicU32::new(1),
            caps,
            data,
            pos: Mutex::new(0),
            gate,
        }));
        ComPtr::from_raw(obj.cast()).unwrap()
    }

    #[test]
    fn factory_validates_args_aliasing_unaligned_and_qi() {
        unsafe {
            assert_eq!(
                MFCreateASFByteStreamPlugin(&IID_IMFByteStreamHandler, null_mut()),
                E_INVALIDARG
            );
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(MFCreateASFByteStreamPlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());

            out = 0x1234usize as *mut c_void;
            assert_eq!(
                MFCreateASFByteStreamPlugin(&IID_IMFMediaSource, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Unaligned riid (+1) and unaligned ppv (+1) with sentinel canaries.
            let mut iid_buf = [0xAAu8; 18];
            let unaligned_iid = iid_buf.as_mut_ptr().add(1).cast::<Guid>();
            unaligned_iid.write_unaligned(IID_IMFByteStreamHandler);
            let mut out_buf = [0xBBu8; 10];
            let unaligned_out = out_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateASFByteStreamPlugin(unaligned_iid, unaligned_out),
                S_OK
            );
            assert_eq!((iid_buf[0], iid_buf[17]), (0xAA, 0xAA));
            assert_eq!((out_buf[0], out_buf[9]), (0xBB, 0xBB));
            let handler = ComPtr::from_raw(unaligned_out.read_unaligned()).unwrap();

            // Aliasing `riid == ppv` snapshots the GUID before writing `*ppv`.
            let mut alias_buf = [0u8; 16];
            alias_buf
                .as_mut_ptr()
                .cast::<Guid>()
                .write_unaligned(IID_IMFByteStreamHandler);
            assert_eq!(
                MFCreateASFByteStreamPlugin(
                    alias_buf.as_ptr().cast::<Guid>(),
                    alias_buf.as_mut_ptr().cast::<*mut c_void>(),
                ),
                S_OK
            );
            let aliased =
                ComPtr::from_raw(alias_buf.as_ptr().cast::<*mut c_void>().read_unaligned())
                    .unwrap();

            // QI identity and negative checks.
            let unk = handler.query_interface(&IID_IUnknown).unwrap();
            let bsh = handler.query_interface(&IID_IMFByteStreamHandler).unwrap();
            assert_eq!(unk.as_ptr(), handler.as_ptr());
            assert_eq!(bsh.as_ptr(), handler.as_ptr());
            assert_eq!(
                com_call_qi(handler.as_ptr(), &IID_IMFMediaSource, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(
                com_call_qi(handler.as_ptr(), &IID_IUnknown, null_mut()),
                E_POINTER
            );

            // Output overlapping our own live COM header is rejected safely.
            assert_eq!(
                MFCreateASFByteStreamPlugin(
                    &IID_IMFByteStreamHandler,
                    handler.as_ptr().cast::<*mut c_void>(),
                ),
                E_POINTER
            );

            // `GetMaxNumberOfBytesRequiredForResolution` matches shared `mfasfsrcsnk` handler.
            let shared = receive_com(|p| MFCreateASFByteStreamHandler(p)).unwrap();
            let mut expected_max = 0u64;
            assert_eq!(
                com_call_slot(
                    shared.as_ptr(),
                    6,
                    (&mut expected_max as *mut u64) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(handler.as_ptr(), 6, 0, 0, 0), E_POINTER);
            let mut max_buf = [0xCCu8; 10];
            let unaligned_max = max_buf.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                com_call_slot(handler.as_ptr(), 6, unaligned_max as u64, 0, 0),
                S_OK
            );
            assert_eq!((max_buf[0], max_buf[9]), (0xCC, 0xCC));
            assert_eq!(unaligned_max.read_unaligned(), expected_max);
            assert!(expected_max > 30);

            // Forged COM object pointing at the plugin vtable is rejected safely.
            let mut forged = asf_plugin_vtable();
            let forged_ptr = (&raw mut forged).cast::<c_void>();
            assert_eq!(com_call_add_ref(forged_ptr), 0);
            assert_eq!(com_call_release(forged_ptr), 0);
            assert_eq!(
                com_call_qi(forged_ptr, &IID_IUnknown, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(forged_ptr, 6, (&mut expected_max as *mut u64) as u64, 0, 0),
                E_INVALIDARG
            );

            drop(bsh);
            drop(unk);
            drop(aliased);
            drop(handler);
        }
    }

    #[test]
    fn end_to_end_asf_resolution_reads_real_samples_and_preserves_cursor() {
        let _platform = TestPlatform::start();
        unsafe {
            let payload: [u8; 16] = [
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
                0x12, 0x34,
            ];
            let stream = build_valid_asf_stream(&payload);
            assert_eq!(com_call_slot(stream.as_ptr(), 7, 1, 0, 0), S_OK);

            let handler =
                receive_com(|out| MFCreateASFByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();
            let wrong =
                receive_com(|out| MFCreateASFByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();

            let (cb, rx) = make_test_callback();
            let url_units: Vec<u16> = "file:///C:/media/clip.asf\0".encode_utf16().collect();
            let mut odd_url = vec![0x5Au8; url_units.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                url_units.as_ptr().cast::<u8>(),
                odd_url.as_mut_ptr().add(1),
                url_units.len() * 2,
            );
            let mut cookie_buf = [0x33u8; 10];
            let cookie_out = cookie_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            let args = [
                stream.as_usize() as u64,
                odd_url.as_ptr().add(1) as u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0u64,
                cookie_out as u64,
                cb.as_usize() as u64,
                handler.as_usize() as u64,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((cookie_buf[0], cookie_buf[9]), (0x33, 0x33));
            let cookie = ComPtr::from_raw(cookie_out.read_unaligned()).unwrap();
            drop(cb);

            let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot_raw(result.as_ptr(), 7, &[]),
                Some(handler.as_usize() as u64)
            );

            // Original byte-stream cursor must be preserved at 1.
            let mut saved_pos = 0u64;
            assert_eq!(
                com_call_slot(
                    stream.as_ptr(),
                    6,
                    (&mut saved_pos as *mut u64) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(saved_pos, 1);

            // Cross-owner EndCreateObject & CancelObjectCreation fail cleanly.
            let mut kind_tmp = u32::MAX;
            let mut obj_tmp: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    wrong.as_ptr(),
                    4,
                    result.as_usize() as u64,
                    (&mut kind_tmp as *mut u32) as u64,
                    (&mut obj_tmp as *mut *mut c_void) as u64,
                ),
                E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(wrong.as_ptr(), 5, cookie.as_usize() as u64, 0, 0),
                E_UNEXPECTED
            );

            // Overlapping output pointers in EndCreateObject are rejected.
            let mut overlap = [0u8; 16];
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    result.as_usize() as u64,
                    overlap.as_mut_ptr() as u64,
                    overlap.as_mut_ptr().add(2) as u64,
                ),
                E_INVALIDARG
            );

            // Unaligned EndCreateObject succeeds and preserves canaries.
            let mut kind_buf = [0x77u8; 6];
            let mut obj_buf = [0x88u8; 10];
            let kind_out = kind_buf.as_mut_ptr().add(1).cast::<u32>();
            let obj_out = obj_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    result.as_usize() as u64,
                    kind_out as u64,
                    obj_out as u64,
                ),
                S_OK
            );
            assert_eq!((kind_buf[0], kind_buf[5]), (0x77, 0x77));
            assert_eq!((obj_buf[0], obj_buf[9]), (0x88, 0x88));
            assert_eq!(kind_out.read_unaligned(), MF_OBJECT_MEDIASOURCE);
            let source = ComPtr::from_raw(obj_out.read_unaligned()).unwrap();

            // Double EndCreateObject -> E_UNEXPECTED; late cancel -> MF_E_UNEXPECTED.
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    result.as_usize() as u64,
                    (&mut kind_tmp as *mut u32) as u64,
                    (&mut obj_tmp as *mut *mut c_void) as u64,
                ),
                E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(handler.as_ptr(), 5, cookie.as_usize() as u64, 0, 0),
                MF_E_UNEXPECTED
            );

            // Verify genuine IMFMediaSource + IMFMediaEventGenerator + sample delivery.
            let _ms = source.query_interface(&IID_IMFMediaSource).unwrap();
            let _eg = source.query_interface(&IID_IMFMediaEventGenerator).unwrap();
            let pd =
                receive_com(|out| com_call_slot(source.as_ptr(), 8, out as u64, 0, 0)).unwrap();
            let mut sd_count = 0u32;
            assert_eq!(
                com_call_slot(pd.as_ptr(), 33, (&mut sd_count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(sd_count, 1);

            let reader = receive_com(|out| {
                MFCreateSourceReaderFromMediaSource(source.as_ptr(), null_mut(), out)
            })
            .unwrap();
            let mut actual_idx = u32::MAX;
            let mut flags = u32::MAX;
            let mut timestamp = -1i64;
            let mut sample_raw: *mut c_void = null_mut();
            let read_args = [
                MF_SOURCE_READER_FIRST_AUDIO_STREAM as u64,
                0u64,
                (&mut actual_idx as *mut u32) as u64,
                (&mut flags as *mut u32) as u64,
                (&mut timestamp as *mut i64) as u64,
                (&mut sample_raw as *mut *mut c_void) as u64,
            ];
            assert_eq!(
                com_call_slot_raw(reader.as_ptr(), 9, &read_args).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((actual_idx, flags, timestamp), (0, 0, 0));
            let sample = ComPtr::from_raw(sample_raw).unwrap();
            let mut duration = 0i64;
            assert_eq!(
                com_call_slot(
                    sample.as_ptr(),
                    37,
                    (&mut duration as *mut i64) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(duration, (payload.len() as i64 * 10_000_000) / 16_000);
            let buf =
                receive_com(|out| com_call_slot(sample.as_ptr(), 41, out as u64, 0, 0)).unwrap();
            let mut data_ptr: *mut u8 = null_mut();
            let mut data_len = 0u32;
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    (&mut data_ptr as *mut *mut u8) as u64,
                    0,
                    (&mut data_len as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(data_ptr, data_len as usize),
                &payload
            );
            assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
            drop(buf);
            drop(sample);
            drop(reader);

            // Second open verifies IMFMediaSource state transitions directly.
            let (cb2, rx2) = make_test_callback();
            let args2 = [
                stream.as_usize() as u64,
                0u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0u64,
                0u64,
                cb2.as_usize() as u64,
                0u64,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args2).unwrap() as HRESULT,
                S_OK
            );
            let res2 = rx2.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut k2 = MF_OBJECT_INVALID;
            let mut s2_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res2.as_usize() as u64,
                    (&mut k2 as *mut u32) as u64,
                    (&mut s2_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(k2, MF_OBJECT_MEDIASOURCE);
            let src2 = ComPtr::from_raw(s2_raw).unwrap();
            let pd2 = receive_com(|out| com_call_slot(src2.as_ptr(), 8, out as u64, 0, 0)).unwrap();
            let empty_pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    src2.as_ptr(),
                    9,
                    pd2.as_usize() as u64,
                    0,
                    empty_pv.as_ptr() as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(src2.as_ptr(), 11, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(src2.as_ptr(), 10, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(src2.as_ptr(), 11, 0, 0, 0),
                MF_E_INVALID_STATE_TRANSITION
            );
            assert_eq!(com_call_slot(src2.as_ptr(), 12, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(src2.as_ptr(), 12, 0, 0, 0), MF_E_SHUTDOWN);
        }
    }

    #[test]
    fn unclaimed_result_shuts_down_source_and_releases_pending_slot() {
        let _platform = TestPlatform::start();
        unsafe {
            let stream = build_valid_asf_stream(&[0x11; 16]);
            let handler =
                receive_com(|out| MFCreateASFByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();
            let (cb, rx) = make_test_callback();
            let args = [
                stream.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb.as_usize() as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                S_OK
            );
            let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let source =
                receive_com(|out| com_call_slot(result.as_ptr(), 6, out as u64, 0, 0)).unwrap();
            let mut forged = result.as_ptr().cast::<usize>().read_unaligned();
            assert!(pin_native_result((&raw mut forged).cast()).is_none());
            assert_eq!(com_call_add_ref((&raw mut forged).cast()), 0);
            let mut kind = 0;
            assert_eq!(
                asf_plugin_end_create_object(
                    handler.as_ptr(),
                    result.as_ptr(),
                    &mut kind,
                    result.as_ptr().cast()
                ),
                E_INVALIDARG
            );
            assert!(PENDING_ASYNC_OPS.load(Ordering::Acquire) > 0);
            // The queue can still hold the result when the channel wakes us.
            // Wait for it to finish delivery before making the last release.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while com_call_release_after_probe(result.as_ptr()) != 1 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            drop(result);
            assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), MF_E_SHUTDOWN);
            assert_eq!(PENDING_ASYNC_OPS.load(Ordering::Acquire), 0);
        }
    }

    unsafe fn com_call_release_after_probe(result: *mut c_void) -> u32 {
        com_call_add_ref(result);
        com_call_release(result)
    }

    #[test]
    fn rejects_invalid_flags_urls_streams_corrupt_asf_and_supports_cancel() {
        let _platform = TestPlatform::start();
        unsafe {
            let handler =
                receive_com(|out| MFCreateASFByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();
            let (cb, _rx) = make_test_callback();
            let bogus = byte_stream_from_bytes(b"NOT-AN-ASF-CONTAINER-HEADER-AT-ALL!!");

            // Null required args.
            let mut args = [
                0u64,
                0u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0u64,
                0u64,
                cb.as_usize() as u64,
                0u64,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_POINTER
            );
            args[0] = bogus.as_usize() as u64;
            args[5] = 0;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_POINTER
            );

            // Mutually exclusive and invalid flags.
            args[5] = cb.as_usize() as u64;
            args[2] = (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM) as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
            );
            args[2] = (MF_RESOLUTION_MEDIASOURCE
                | MF_RESOLUTION_IGNORE_EXTENSION
                | MF_RESOLUTION_KEEP_ALIVE) as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
            );
            args[2] = MF_RESOLUTION_BYTESTREAM as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_INVALIDARG
            );
            args[2] = 0;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_INVALIDARG
            );

            // Remote URL hints and UNC paths are rejected without network access.
            args[2] = MF_RESOLUTION_MEDIASOURCE as u64;
            for remote in [
                "http://example.com/clip.asf\0",
                "https://example.com/clip.asf\0",
                "mms://stream.local/clip.asf\0",
                "rtsp://stream.local/clip.asf\0",
                "\\\\server\\share\\clip.asf\0",
                "file://remote-host/share/clip.asf\0",
            ] {
                let wide: Vec<u16> = remote.encode_utf16().collect();
                args[1] = wide.as_ptr() as u64;
                assert_eq!(
                    com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                    MF_E_UNSUPPORTED_SCHEME
                );
            }
            args[1] = 0;

            // Passing own plugin as callback or byte stream is rejected.
            args[5] = handler.as_usize() as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_INVALIDARG
            );
            args[0] = handler.as_usize() as u64;
            args[5] = cb.as_usize() as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                E_INVALIDARG
            );

            // Non-seekable stream is rejected synchronously with MF_E_BYTESTREAM_NOT_SEEKABLE.
            let non_seekable = make_custom_stream(1, vec![0u8; 64], None);
            args[0] = non_seekable.as_usize() as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                MF_E_BYTESTREAM_NOT_SEEKABLE
            );

            // Non-ASF stream fails asynchronously with MF_E_UNSUPPORTED_BYTESTREAM_TYPE.
            let (cb_bad, rx_bad) = make_test_callback();
            args[0] = bogus.as_usize() as u64;
            args[5] = cb_bad.as_usize() as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                S_OK
            );
            let bad_res = rx_bad.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind = MF_OBJECT_MEDIASOURCE;
            let mut obj: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    bad_res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                MF_E_UNSUPPORTED_BYTESTREAM_TYPE
            );
            assert_eq!(kind, MF_OBJECT_INVALID);
            assert!(obj.is_null());

            // Truncated ASF header fails asynchronously with MF_E_ASF_INVALIDDATA.
            let mut corrupt_asf = vec![0u8; 64];
            corrupt_asf[..16].copy_from_slice(&ASF_HEADER_OBJECT.to_bytes());
            corrupt_asf[16..24].copy_from_slice(&1024u64.to_le_bytes());
            let corrupt_stream = byte_stream_from_bytes(&corrupt_asf);
            let (cb_corrupt, rx_corrupt) = make_test_callback();
            args[0] = corrupt_stream.as_usize() as u64;
            args[5] = cb_corrupt.as_usize() as u64;
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                S_OK
            );
            let corrupt_res = rx_corrupt.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    corrupt_res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                MF_E_ASF_INVALIDDATA
            );
            assert_eq!(kind, MF_OBJECT_INVALID);
            assert!(obj.is_null());

            // Cancellation while worker is blocked in stream Read delivers MF_E_OPERATION_CANCELLED.
            let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
            let blocking_bs = make_custom_stream(1 | 4, vec![0u8; 64], Some(Arc::clone(&gate)));
            let (cb_cancel, rx_cancel) = make_test_callback();
            let mut cancel_cookie_raw: *mut c_void = null_mut();
            let cancel_args = [
                blocking_bs.as_usize() as u64,
                0u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0u64,
                (&mut cancel_cookie_raw as *mut *mut c_void) as u64,
                cb_cancel.as_usize() as u64,
                0u64,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &cancel_args).unwrap() as HRESULT,
                S_OK
            );
            let cancel_cookie = ComPtr::from_raw(cancel_cookie_raw).unwrap();
            {
                let (lock, cv) = &*gate;
                let mut st = lock.lock().unwrap();
                while !st.0 {
                    st = cv.wait(st).unwrap();
                }
            }
            assert_eq!(
                com_call_slot(handler.as_ptr(), 5, cancel_cookie.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(handler.as_ptr(), 5, cancel_cookie.as_usize() as u64, 0, 0),
                MF_E_UNEXPECTED
            );
            {
                let (lock, cv) = &*gate;
                let mut st = lock.lock().unwrap();
                st.1 = true;
                cv.notify_all();
            }
            let cancel_res = rx_cancel.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    cancel_res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                MF_E_OPERATION_CANCELLED
            );
            assert_eq!(kind, MF_OBJECT_INVALID);
            assert!(obj.is_null());

            // Null cookie / foreign cookie cancellation errors.
            assert_eq!(com_call_slot(handler.as_ptr(), 5, 0, 0, 0), E_POINTER);
            assert_eq!(
                com_call_slot(handler.as_ptr(), 5, bogus.as_usize() as u64, 0, 0),
                E_UNEXPECTED
            );
        }
    }
}
