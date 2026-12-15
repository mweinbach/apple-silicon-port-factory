//! Verified guest-local HTTP/HTTPS Media Foundation scheme plugin factories for
//! `mf.dll`:
//! - `MFCreateHttpSchemePlugin` (`CLSID_HttpSchemePlugin` -> `IMFSchemeHandler`
//!   for loopback `http:` / `httpd:` URLs)
//! - `MFCreateSecureHttpSchemePlugin` (`CLSID_SecureHttpSchemePlugin` ->
//!   `IMFSchemeHandler` for loopback `https:` / `httpsd:` URLs over TLS 1.2/1.3
//!   with strict default WebPKI verification and `MFNETSOURCE_SSLCERTIFICATE_MANAGER`
//!   / `IMFSSLCertificateManager` callback support)
//!
//! # Static factual ABI evidence
//! - MinGW-w64 `mf.def` (`MFCreateHttpSchemePlugin@8`,
//!   `MFCreateSecureHttpSchemePlugin@8`) and Windows Media Foundation `mfidl.h`
//!   scheme-plugin factory signature:
//!   `STDAPI MFCreateHttpSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
//!   `STDAPI MFCreateSecureHttpSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
//! - Wine 12.0-rc2 `dlls/mf/{mf.spec,mf.idl,mf.rgs,main.c,scheme_handler.c,network.c}`,
//!   `include/{mfidl.idl,mfobjects.idl,nserror.h}`, and `libs/mfuuid/mfuuid.c`
//!   (Copyright 2022 Nikolay Sivov, 2026 Reyka Matthies for CodeWeavers,
//!   LGPL-2.1-or-later):
//!   - `CLSID_HttpSchemePlugin` = `{44cb442b-9da9-49df-b3fd-023777b16e50}`
//!     (handles `http:`, `httpd:`).
//!   - `CLSID_SecureHttpSchemePlugin` = `{37a61c8b-7f8e-4d08-b12b-248d73e9ab4f}`
//!     (handles `https:`, `httpsd:`).
//!   - `IMFSchemeHandler` (`IID {6d4c7b74-52a0-4bb7-b0db-55f29f47a668}`):
//!     6-slot Win64 COM vtable (`QueryInterface`, `AddRef`, `Release`,
//!     `BeginCreateObject`, `EndCreateObject`, `CancelObjectCreation`).
//!   - Read-only resolution (`MF_RESOLUTION_WRITE` returns `E_INVALIDARG`).
//!   - Populates `IMFAttributes` on the resulting read-only `IMFByteStream`:
//!     clears `MF_BYTESTREAM_ORIGIN_NAME`, sets `MF_BYTESTREAM_EFFECTIVE_URL`,
//!     `MF_BYTESTREAM_CONTENT_TYPE` (defaulting to `"application/octet-stream"`),
//!     and `MF_BYTESTREAM_LAST_MODIFIED_TIME` (8-byte `FILETIME` blob when
//!     `Last-Modified` parses via `InternetTimeToSystemTimeW` +
//!     `SystemTimeToFileTime`).
//!   - When `MF_RESOLUTION_MEDIASOURCE` is set, delegates the resolved byte
//!     stream to `IMFSourceResolver::CreateObjectFromByteStream`.
//!   - Maps HTTP status codes to `nserror.h` / Win32 HRESULTs (`401/403/407` ->
//!     `E_ACCESSDENIED`, `404` -> `NS_E_FILE_NOT_FOUND`, `410` ->
//!     `NS_E_RESOURCE_GONE`, other `4xx` -> `NS_E_BAD_REQUEST`, `500` ->
//!     `NS_E_INTERNAL_SERVER_ERROR`, `502` -> `NS_E_ERROR_FROM_PROXY`, `503` ->
//!     `NS_E_SERVER_UNAVAILABLE`, `504` -> `NS_E_PROXY_TIMEOUT`, other `5xx`
//!     except `505` -> `NS_E_BAD_REQUEST`).
//! - Windows SDK `mfidl.h`:
//!   - `MFNETSOURCE_SSLCERTIFICATE_MANAGER` (`PROPERTYKEY { fmtid:
//!     {55e6cb27-e69b-4267-940c-2d7ec5bb8a0f}, pid: 0 }`, `VT_UNKNOWN`) passed
//!     in `IPropertyStore *pProps` to `IMFSchemeHandler::BeginCreateObject`.
//!   - `IID_IMFSSLCertificateManager` (`{61f7d887-1230-4a8b-aeba-8ad434d1a64d}`):
//!     8-slot Win64 COM vtable (`[6] GetCertificatePolicy`,
//!     `[7] OnServerCertificate`).
//! - Retail x64 `combase.dll!CoCreateInstance`: null `ppvHandler` returns
//!   `E_INVALIDARG` (`0x80070057`), consistent with sibling `mf.dll` plugin
//!   factories (`url196.rs`, `asf207.rs`, `nsc234.rs`).
//! - Security boundary: strictly guest-local loopback HTTP/1.1 (`127.0.0.1`,
//!   `localhost`, `[::1]`) using shared `crate::net_tls` transport. Zero
//!   external network traffic; non-loopback hosts, remote redirect targets,
//!   HTTPS->HTTP downgrades, cross-scheme switches, embedded credentials,
//!   control characters, `%00`, `PORT_OFFLINE=1`, and oversized responses are
//!   rejected cleanly. Default HTTPS certificate verification is strict WebPKI;
//!   custom server certificate validation runs only when explicitly opted into
//!   via `MFNETSOURCE_SSLCERTIFICATE_MANAGER` (`GetCertificatePolicy` ->
//!   `pfOverrideAutomaticCheck == TRUE` -> `OnServerCertificate`), while
//!   retaining full `rustls` TLS 1.2/1.3 signature verification.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::com::private::PrivateComTable;
use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, register_vtable_once, ComPtr, Guid,
    IID_IStream, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::time::SystemTimeToFileTime;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::{
    MF_E_OPERATION_CANCELLED, MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::{
    async_extension, create_leased_result, pin_native_result, StateLease,
};
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAttributes, IID_IMFAsyncCallback, MFASYNC_CALLBACK_QUEUE_IO,
    MFCreateMFByteStreamOnStream, MFInvokeCallback, MFPutWorkItem,
};
use crate::misc::ole32::PropVariantClear;
use crate::misc::winhttp::{wininet_offline, InternetTimeToSystemTimeW};
use crate::misc::wininet::loopback_address;
use crate::net_tls::{self, TlsVerifyPolicy};
use crate::types::{
    err, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FILETIME, HRESULT,
    SYSTEMTIME, S_FALSE, S_OK,
};

use super::{receive_com, MFCreateSourceResolver};

// ============================================================================
// Constants, IIDs, HRESULTs & Bounded Resource Limits
// ============================================================================

/// `IID_IMFSchemeHandler` (`mfidl.h`).
const IID_IMF_SCHEME_HANDLER: Guid = guid("6d4c7b74-52a0-4bb7-b0db-55f29f47a668");

/// `IID_ISequentialStream` (`objidl.h`).
const IID_I_SEQUENTIAL_STREAM: Guid = guid("0c733a30-2a1c-11ce-ade5-00aa0044773d");

/// `IID_IPropertyStore` (`propsys.h`).
const IID_I_PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

/// `MFNETSOURCE_SSLCERTIFICATE_MANAGER` property fmtid (`mfidl.h`, pid = 0).
const MFNETSOURCE_SSLCERTIFICATE_MANAGER: Guid = guid("55e6cb27-e69b-4267-940c-2d7ec5bb8a0f");

/// `IID_IMFSSLCertificateManager` (`mfidl.h`).
const IID_IMF_SSL_CERTIFICATE_MANAGER: Guid = guid("61f7d887-1230-4a8b-aeba-8ad434d1a64d");

/// `MF_BYTESTREAM_ORIGIN_NAME` (`mfobjects.idl`).
const MF_BYTESTREAM_ORIGIN_NAME: Guid = guid("fc358288-3cb6-460c-a424-b6681260375a");

/// `MF_BYTESTREAM_CONTENT_TYPE` (`mfobjects.idl`).
const MF_BYTESTREAM_CONTENT_TYPE: Guid = guid("fc358289-3cb6-460c-a424-b6681260375a");

/// `MF_BYTESTREAM_LAST_MODIFIED_TIME` (`mfobjects.idl`).
const MF_BYTESTREAM_LAST_MODIFIED_TIME: Guid = guid("fc35828b-3cb6-460c-a424-b6681260375a");

/// `MF_BYTESTREAM_EFFECTIVE_URL` (`mfobjects.idl`).
const MF_BYTESTREAM_EFFECTIVE_URL: Guid = guid("9afa0209-89d1-42af-8456-1de6b562d691");

// Source resolver flags (`mfidl.h`).
const MF_RESOLUTION_MEDIASOURCE: u32 = 0x0000_0001;
const MF_RESOLUTION_BYTESTREAM: u32 = 0x0000_0002;
const MF_RESOLUTION_IGNORE_EXTENSION: u32 = 0x0000_0010;
const MF_RESOLUTION_KEEP_ALIVE: u32 = 0x0000_0020;
const MF_RESOLUTION_WRITE: u32 = 0x0002_0000;

// `MF_OBJECT_TYPE` values (`mfidl.h`).
const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MF_OBJECT_BYTESTREAM: u32 = 1;
const MF_OBJECT_INVALID: u32 = 2;

// `nserror.h` / `winerror.h` HRESULTs mapped from HTTP / network errors
// (matching Wine 12 `network.c`).
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const NS_E_FILE_NOT_FOUND: HRESULT = 0xC00D_001Au32 as HRESULT;
const NS_E_CONNECTION_FAILURE: HRESULT = 0xC00D_0029u32 as HRESULT;
const NS_E_SERVER_NOT_FOUND: HRESULT = 0xC00D_0035u32 as HRESULT;
const NS_E_INTERNAL_SERVER_ERROR: HRESULT = 0xC00D_2EE2u32 as HRESULT;
const NS_E_BAD_REQUEST: HRESULT = 0xC00D_2EE3u32 as HRESULT;
const NS_E_ERROR_FROM_PROXY: HRESULT = 0xC00D_2EE4u32 as HRESULT;
const NS_E_PROXY_TIMEOUT: HRESULT = 0xC00D_2EE5u32 as HRESULT;
const NS_E_SERVER_UNAVAILABLE: HRESULT = 0xC00D_2EE6u32 as HRESULT;
const NS_E_RESOURCE_GONE: HRESULT = 0xC00D_2EFCu32 as HRESULT;

// WinINet / WinHTTP TLS error codes mapped via `HRESULT_FROM_WIN32`.
const ERROR_WINHTTP_SECURE_CERT_DATE_INVALID: u32 = 12037;
const ERROR_WINHTTP_SECURE_CERT_CN_INVALID: u32 = 12038;
const ERROR_WINHTTP_SECURE_INVALID_CA: u32 = 12045;
const ERROR_WINHTTP_SECURE_CHANNEL_ERROR: u32 = 12157;

// Structured storage HRESULTs for read-only `IStream`.
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as HRESULT;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as HRESULT;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as HRESULT;
const STGTY_STREAM: u32 = 2;
const STGM_READ: u32 = 0;
const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;
const STREAM_SEEK_END: u32 = 2;

const VT_UNKNOWN: u16 = 13;

// Async work item progress states.
const PHASE_REQUESTED: u8 = 0;
const PHASE_CANCELLED: u8 = 1;
const PHASE_COMPLETED: u8 = 2;

// Bounded resource limits.
const MAX_URL_CHARS: usize = 32_768;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_SERVER_CERT_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 10;
const MAX_INTERIM_RESPONSES: usize = 16;
const MAX_LIVE_PLUGINS: usize = 1024;
const MAX_LIVE_COOKIES: usize = 1024;
const MAX_LIVE_JOBS: usize = 1024;
const MAX_LIVE_STREAMS: usize = 1024;
const MAX_PENDING_ASYNC_OPS: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FETCH_DEADLINE: Duration = Duration::from_secs(15);

const MF_HTTP_USER_AGENT: &str = "NSPlayer/12.00.19041.4894 WMFSDK/12.00.19041.4894";

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

static LIVE_HTTP_PLUGINS: LazyLock<PrivateComTable<HttpSchemeState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PLUGINS));
static LIVE_CANCEL_COOKIES: LazyLock<PrivateComTable<CancelCookieState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_COOKIES));
static LIVE_WORK_JOBS: LazyLock<PrivateComTable<WorkJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_JOBS));
static LIVE_RO_STREAMS: LazyLock<PrivateComTable<ReadOnlyMemStream>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_STREAMS));

// ============================================================================
// Checked Guest Memory & Callback Reentry Validation
// ============================================================================

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as HRESULT
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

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
    LIVE_HTTP_PLUGINS.overlaps_any(addr, len)
        || LIVE_CANCEL_COOKIES.overlaps_any(addr, len)
        || LIVE_WORK_JOBS.overlaps_any(addr, len)
        || LIVE_RO_STREAMS.overlaps_any(addr, len)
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
fn writable_guest_bytes(ptr: *mut u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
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
        _ => hresult_from_win32(code),
    })
}

fn encode_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe fn is_own_non_callback_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_HTTP_PLUGINS.contains(addr)
        || LIVE_CANCEL_COOKIES.contains(addr)
        || LIVE_WORK_JOBS.contains(addr)
        || LIVE_RO_STREAMS.contains(addr)
        || async_extension(obj).is_some()
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == http_scheme_vtable()
            || vt == cancel_cookie_vtable()
            || vt == work_job_vtable()
            || vt == ro_stream_vtable()
        {
            return true;
        }
    }
    false
}

unsafe fn validate_async_callback(
    callback: *mut c_void,
    null_hr: HRESULT,
) -> Result<usize, HRESULT> {
    if callback.is_null() {
        return Err(null_hr);
    }
    let add_ref_fn = validated_com_method(callback, 1)?;
    for slot in [2usize, 3, 4] {
        validated_com_method(callback, slot)?;
    }
    if is_own_non_callback_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(add_ref_fn)
}

unsafe fn validate_unknown_slots(obj: *mut c_void) -> Result<usize, HRESULT> {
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
    unsafe fn retain_callback(ptr: *mut c_void, null_hr: HRESULT) -> Result<Self, HRESULT> {
        let add_ref_fn = validate_async_callback(ptr, null_hr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_async_callback(ptr, null_hr)?;
        Ok(guard)
    }

    unsafe fn retain_unknown(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let add_ref_fn = validate_unknown_slots(ptr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_unknown_slots(ptr)?;
        Ok(guard)
    }

    unsafe fn from_raw_validated(ptr: *mut c_void, slots: &[usize]) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let guard = Self(ptr);
        for &slot in slots {
            validated_com_method(ptr, slot)?;
        }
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

struct PendingAsyncPermit;

impl PendingAsyncPermit {
    fn acquire() -> Result<Self, HRESULT> {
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
// Read-Only In-Memory IStream (backed by immutable fetched HTTP body)
// ============================================================================

#[repr(C)]
#[derive(Default)]
struct Win64StatStg {
    pwcs_name: *mut u16,
    type_: u32,
    _pad0: u32,
    cb_size: u64,
    mtime: FILETIME,
    ctime: FILETIME,
    atime: FILETIME,
    grf_mode: u32,
    grf_locks_supported: u32,
    clsid: [u8; 16],
    grf_state_bits: u32,
    reserved: u32,
}

const _: () = assert!(std::mem::size_of::<Win64StatStg>() == 80);
const _: () = assert!(std::mem::offset_of!(Win64StatStg, grf_mode) == 48);

struct ReadOnlyMemStream {
    data: Arc<Vec<u8>>,
    pos: Mutex<u64>,
}

unsafe extern "win64" fn ro_stream_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_RO_STREAMS.query_interface(
        this,
        riid,
        ppv,
        &[IID_I_SEQUENTIAL_STREAM, IID_IStream],
        writable_guest,
    )
}

unsafe extern "win64" fn ro_stream_add_ref(this: *mut c_void) -> u32 {
    LIVE_RO_STREAMS.add_ref(this)
}

unsafe extern "win64" fn ro_stream_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_RO_STREAMS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn ro_stream_read(
    this: *mut c_void,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() && write_checked(pcb_read, 0).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    let Some(stream) = LIVE_RO_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if cb > 0 && !writable_guest_bytes(pv, cb as usize) {
        return STG_E_INVALIDPOINTER;
    }
    let mut pos = stream.pos.lock().unwrap_or_else(|e| e.into_inner());
    let len = stream.data.len() as u64;
    let cur = *pos;
    let avail = len.saturating_sub(cur).min(u64::from(cb)) as usize;
    if avail > 0 {
        let start = cur as usize;
        std::ptr::copy_nonoverlapping(stream.data[start..start + avail].as_ptr(), pv, avail);
        *pos = cur.saturating_add(avail as u64);
    }
    drop(pos);
    if !pcb_read.is_null() && write_checked(pcb_read, avail as u32).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    if avail == cb as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ro_stream_write(
    this: *mut c_void,
    _pv: *const u8,
    _cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() && write_checked(pcb_written, 0).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn ro_stream_seek(
    this: *mut c_void,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_position: *mut u64,
) -> HRESULT {
    let Some(stream) = LIVE_RO_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if !plib_new_position.is_null() && !writable_guest(plib_new_position) {
        return STG_E_INVALIDPOINTER;
    }
    let mut pos = stream.pos.lock().unwrap_or_else(|e| e.into_inner());
    let base: i128 = match dw_origin {
        STREAM_SEEK_SET => 0,
        STREAM_SEEK_CUR => *pos as i128,
        STREAM_SEEK_END => stream.data.len() as i128,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let next = base + i128::from(dlib_move);
    if next < 0 || next > i64::MAX as i128 {
        return STG_E_INVALIDFUNCTION;
    }
    let next_u64 = next as u64;
    *pos = next_u64;
    drop(pos);
    if !plib_new_position.is_null() && write_checked(plib_new_position, next_u64).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    S_OK
}

unsafe extern "win64" fn ro_stream_set_size(this: *mut c_void, _lib_new_size: u64) -> HRESULT {
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn ro_stream_copy_to(
    this: *mut c_void,
    _pstm: *mut c_void,
    _cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if !pcb_read.is_null() && write_checked(pcb_read, 0).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    if !pcb_written.is_null() && write_checked(pcb_written, 0).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ro_stream_commit(this: *mut c_void, _flags: u32) -> HRESULT {
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ro_stream_revert(this: *mut c_void) -> HRESULT {
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ro_stream_lock_region(
    this: *mut c_void,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn ro_stream_unlock_region(
    this: *mut c_void,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    if LIVE_RO_STREAMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn ro_stream_stat(
    this: *mut c_void,
    pstatstg: *mut Win64StatStg,
    _grf_stat_flag: u32,
) -> HRESULT {
    if pstatstg.is_null() || !writable_guest(pstatstg) {
        return STG_E_INVALIDPOINTER;
    }
    let Some(stream) = LIVE_RO_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let stat = Win64StatStg {
        type_: STGTY_STREAM,
        cb_size: stream.data.len() as u64,
        grf_mode: STGM_READ,
        ..Win64StatStg::default()
    };
    pstatstg.write_unaligned(stat);
    S_OK
}

unsafe extern "win64" fn ro_stream_clone(
    this: *mut c_void,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    if ppstm.is_null() || !writable_guest(ppstm) {
        return STG_E_INVALIDPOINTER;
    }
    ppstm.write_unaligned(null_mut());
    let Some(stream) = LIVE_RO_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let cur = *stream.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = match LIVE_RO_STREAMS.alloc(
        ro_stream_vtable(),
        Arc::new(ReadOnlyMemStream {
            data: Arc::clone(&stream.data),
            pos: Mutex::new(cur),
        }),
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppstm, cloned).is_err() {
        drop(LIVE_RO_STREAMS.revoke(cloned));
        return STG_E_INVALIDPOINTER;
    }
    S_OK
}

fn ro_stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            ro_stream_qi as *const () as usize,
            ro_stream_add_ref as *const () as usize,
            ro_stream_release as *const () as usize,
            ro_stream_read as *const () as usize,
            ro_stream_write as *const () as usize,
            ro_stream_seek as *const () as usize,
            ro_stream_set_size as *const () as usize,
            ro_stream_copy_to as *const () as usize,
            ro_stream_commit as *const () as usize,
            ro_stream_revert as *const () as usize,
            ro_stream_lock_region as *const () as usize,
            ro_stream_unlock_region as *const () as usize,
            ro_stream_stat as *const () as usize,
            ro_stream_clone as *const () as usize,
        ]
    })
}

// ============================================================================
// Loopback HTTP/HTTPS URL Parsing & Validation
// ============================================================================

#[derive(Clone, Debug)]
struct ParsedLoopbackUrl {
    secure: bool,
    host: String,
    authority: String,
    connect_ip: IpAddr,
    port: u16,
    request_target: String,
    effective_url: String,
}

fn parse_loopback_http_url(raw: &str, expect_secure: bool) -> Result<ParsedLoopbackUrl, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'\\')
        || raw.to_ascii_lowercase().contains("%00")
    {
        return Err(E_INVALIDARG);
    }
    let Some((scheme_raw, after_scheme)) = raw.split_once("://") else {
        let has_other_scheme = raw
            .split(['/', '\\'])
            .next()
            .is_some_and(|head| head.contains(':'));
        return Err(if has_other_scheme {
            MF_E_UNSUPPORTED_SCHEME
        } else {
            E_INVALIDARG
        });
    };

    let (secure, default_port, canonical_scheme) = if scheme_raw.eq_ignore_ascii_case("http")
        || scheme_raw.eq_ignore_ascii_case("httpd")
    {
        if expect_secure {
            return Err(MF_E_UNSUPPORTED_SCHEME);
        }
        (false, 80u16, "http")
    } else if scheme_raw.eq_ignore_ascii_case("https") || scheme_raw.eq_ignore_ascii_case("httpsd")
    {
        if !expect_secure {
            return Err(MF_E_UNSUPPORTED_SCHEME);
        }
        (true, 443u16, "https")
    } else {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    };

    // Strip any fragment (`#...`).
    let no_frag = after_scheme.split('#').next().unwrap_or("");
    let split_idx = no_frag.find(['/', '?']).unwrap_or(no_frag.len());
    let authority_raw = &no_frag[..split_idx];
    let tail_raw = &no_frag[split_idx..];

    if authority_raw.is_empty() || authority_raw.contains('@') {
        return Err(E_INVALIDARG);
    }

    let (host_str, port, explicit_port) = if let Some(rest) = authority_raw.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err(E_INVALIDARG);
        };
        let ipv6_host = &rest[..close];
        let after_bracket = &rest[close + 1..];
        let (port, explicit) = if after_bracket.is_empty() {
            (default_port, false)
        } else if let Some(p_str) = after_bracket.strip_prefix(':') {
            let parsed = p_str.parse::<u16>().map_err(|_| E_INVALIDARG)?;
            if parsed == 0 {
                return Err(E_INVALIDARG);
            }
            (parsed, true)
        } else {
            return Err(E_INVALIDARG);
        };
        (ipv6_host, port, explicit)
    } else if let Some((h, p_str)) = authority_raw.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err(E_INVALIDARG);
        }
        let parsed = p_str.parse::<u16>().map_err(|_| E_INVALIDARG)?;
        if parsed == 0 {
            return Err(E_INVALIDARG);
        }
        (h, parsed, true)
    } else {
        (authority_raw, default_port, false)
    };

    if host_str.is_empty() {
        return Err(E_INVALIDARG);
    }

    // Strictly enforce loopback-only targets (`127.0.0.0/8`, `localhost`, `::1`).
    // External hosts are rejected without any DNS or network traffic.
    let Some(connect_ip) = loopback_address(host_str) else {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    };

    let request_target = if tail_raw.is_empty() {
        "/".to_string()
    } else if tail_raw.starts_with('?') {
        format!("/{tail_raw}")
    } else {
        tail_raw.to_string()
    };

    let formatted_host = if host_str.contains(':') {
        format!("[{host_str}]")
    } else {
        host_str.to_string()
    };
    let authority = if explicit_port || port != default_port {
        format!("{formatted_host}:{port}")
    } else {
        formatted_host.clone()
    };
    let effective_url = format!("{canonical_scheme}://{authority}{request_target}");

    Ok(ParsedLoopbackUrl {
        secure,
        host: host_str.to_string(),
        authority,
        connect_ip,
        port,
        request_target,
        effective_url,
    })
}

// ============================================================================
// IMFSSLCertificateManager Bridge (MFNETSOURCE_SSLCERTIFICATE_MANAGER)
// ============================================================================

#[repr(C)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

/// Custom `rustls::ServerCertVerifier` bridging `IMFSSLCertificateManager::OnServerCertificate`
/// while preserving `rustls`'s full TLS 1.2/1.3 handshake signature verification.
#[derive(Debug)]
struct MfSslCertVerifier {
    webpki: Arc<WebPkiServerVerifier>,
    mgr: Arc<GuestComRef>,
    url_w: Vec<u16>,
}

impl std::fmt::Debug for GuestComRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("GuestComRef").field(&self.0).finish()
    }
}

impl ServerCertVerifier for MfSslCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let cert_bytes = end_entity.as_ref();
        if cert_bytes.is_empty() || cert_bytes.len() > MAX_SERVER_CERT_BYTES {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        unsafe {
            let mgr_ptr = self.mgr.as_ptr();
            let Ok(on_server_cert_fn) = validated_com_method(mgr_ptr, 7) else {
                return Err(rustls::Error::InvalidCertificate(
                    CertificateError::UnknownIssuer,
                ));
            };
            let mut cert_copy = cert_bytes.to_vec();
            let mut is_good: i32 = 0;
            let hr = crate::call_guest8(
                on_server_cert_fn,
                mgr_ptr as u64,
                self.url_w.as_ptr() as u64,
                cert_copy.as_mut_ptr() as u64,
                cert_copy.len() as u64,
                (&raw mut is_good) as u64,
                0,
                0,
                0,
            ) as HRESULT;
            if hr >= 0 && is_good != 0 {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::InvalidCertificate(
                    CertificateError::UnknownIssuer,
                ))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }
}

/// Extract an optional `IMFSSLCertificateManager` from `pProps` via
/// `IPropertyStore::GetValue(MFNETSOURCE_SSLCERTIFICATE_MANAGER)`.
unsafe fn extract_ssl_cert_manager(props: &GuestComRef) -> Option<Arc<GuestComRef>> {
    let qi_fn = validated_com_method(props.as_ptr(), 0).ok()?;
    let mut ps_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi_fn,
        props.as_ptr() as u64,
        (&IID_I_PROPERTY_STORE as *const Guid) as u64,
        (&raw mut ps_raw) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || ps_raw.is_null() {
        return None;
    }
    let ps = GuestComRef::from_raw_validated(ps_raw, &[1, 2, 5]).ok()?;
    let get_val_fn = validated_com_method(ps.as_ptr(), 5).ok()?;

    let key = PropertyKey {
        fmtid: MFNETSOURCE_SSLCERTIFICATE_MANAGER,
        pid: 0,
    };
    let mut pv = [0u8; 24];
    let hr = crate::call_guest8(
        get_val_fn,
        ps.as_ptr() as u64,
        (&key as *const PropertyKey) as u64,
        pv.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        let _ = PropVariantClear(pv.as_mut_ptr());
        return None;
    }
    let vt = u16::from_le_bytes([pv[0], pv[1]]);
    let mgr_opt = if vt == VT_UNKNOWN {
        let punk = (pv.as_ptr().add(8).cast::<*mut c_void>()).read_unaligned();
        if !punk.is_null() {
            if let Ok(unk_qi) = validated_com_method(punk, 0) {
                let mut mgr_raw: *mut c_void = null_mut();
                let qhr = crate::call_guest8(
                    unk_qi,
                    punk as u64,
                    (&IID_IMF_SSL_CERTIFICATE_MANAGER as *const Guid) as u64,
                    (&raw mut mgr_raw) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if qhr >= 0 && !mgr_raw.is_null() {
                    GuestComRef::from_raw_validated(mgr_raw, &[1, 2, 6, 7])
                        .ok()
                        .map(Arc::new)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let _ = PropVariantClear(pv.as_mut_ptr());
    mgr_opt
}

unsafe fn build_https_client_config(
    ssl_mgr: Option<&Arc<GuestComRef>>,
    effective_url: &str,
) -> Result<Arc<ClientConfig>, HRESULT> {
    if let Some(mgr) = ssl_mgr {
        if let Ok(policy_fn) = validated_com_method(mgr.as_ptr(), 6) {
            let url_w = encode_wide_z(effective_url);
            let mut override_auto: i32 = 0;
            let mut client_cert_avail: i32 = 0;
            let hr = crate::call_guest8(
                policy_fn,
                mgr.as_ptr() as u64,
                url_w.as_ptr() as u64,
                (&raw mut override_auto) as u64,
                (&raw mut client_cert_avail) as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr >= 0 && override_auto != 0 {
                let webpki = net_tls::build_webpki_verifier(net_tls::root_cert_store())
                    .map_err(|_| hresult_from_win32(ERROR_WINHTTP_SECURE_CHANNEL_ERROR))?;
                let verifier = Arc::new(MfSslCertVerifier {
                    webpki,
                    mgr: Arc::clone(mgr),
                    url_w,
                });
                let mut cfg = ClientConfig::builder_with_provider(net_tls::crypto_provider())
                    .with_safe_default_protocol_versions()
                    .map_err(|_| hresult_from_win32(ERROR_WINHTTP_SECURE_CHANNEL_ERROR))?
                    .dangerous()
                    .with_custom_certificate_verifier(verifier)
                    .with_no_client_auth();
                cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
                return Ok(Arc::new(cfg));
            }
        }
    }
    Ok(net_tls::build_tls_config(
        TlsVerifyPolicy::strict(),
        &[b"http/1.1"],
    ))
}

// ============================================================================
// Guest-Local Loopback HTTP/1.1 Client (Plain + TLS)
// ============================================================================

struct FetchedHttpResponse {
    effective_url: String,
    content_type: Option<String>,
    last_modified: Option<String>,
    body: Vec<u8>,
}

fn map_http_status(status: u16) -> HRESULT {
    match status {
        200 | 206 => S_OK,
        401 | 403 | 407 => E_ACCESSDENIED,
        404 => NS_E_FILE_NOT_FOUND,
        410 => NS_E_RESOURCE_GONE,
        400..=499 => NS_E_BAD_REQUEST,
        500 => NS_E_INTERNAL_SERVER_ERROR,
        502 => NS_E_ERROR_FROM_PROXY,
        503 => NS_E_SERVER_UNAVAILABLE,
        504 => NS_E_PROXY_TIMEOUT,
        501 | 506..=599 => NS_E_BAD_REQUEST,
        _ => NS_E_CONNECTION_FAILURE,
    }
}

fn map_transport_io_error(err: &io::Error) -> HRESULT {
    if let Some(tls_err) = err.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        return match tls_err {
            rustls::Error::InvalidCertificate(cert_err) => match cert_err {
                CertificateError::Expired
                | CertificateError::NotValidYet
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYetContext { .. } => {
                    hresult_from_win32(ERROR_WINHTTP_SECURE_CERT_DATE_INVALID)
                }
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. } => {
                    hresult_from_win32(ERROR_WINHTTP_SECURE_CERT_CN_INVALID)
                }
                CertificateError::UnknownIssuer | CertificateError::BadSignature => {
                    hresult_from_win32(ERROR_WINHTTP_SECURE_INVALID_CA)
                }
                _ => hresult_from_win32(ERROR_WINHTTP_SECURE_CHANNEL_ERROR),
            },
            _ => hresult_from_win32(ERROR_WINHTTP_SECURE_CHANNEL_ERROR),
        };
    }
    match err.kind() {
        io::ErrorKind::ConnectionRefused => NS_E_SERVER_NOT_FOUND,
        _ => NS_E_CONNECTION_FAILURE,
    }
}

// Check the deadline below rustls and BufReader. A peer can otherwise keep
// a handshake, single header line or chunk trailer alive with short reads.
struct FetchSocket<'a> {
    tcp: TcpStream,
    progress: &'a Progress,
    deadline: Instant,
}

impl FetchSocket<'_> {
    fn timeout(&self) -> io::Result<Duration> {
        if self.progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left.min(IO_TIMEOUT))
    }
}

impl Read for FetchSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(self.timeout()?))?;
        self.tcp.read(buf)
    }
}

impl Write for FetchSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(Some(self.timeout()?))?;
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

trait FetchStream: Read + Write {}
impl<T: Read + Write> FetchStream for T {}

fn read_header_block(
    reader: &mut BufReader<impl Read>,
    progress: &Progress,
    deadline: Instant,
) -> Result<Vec<u8>, HRESULT> {
    let mut block = Vec::with_capacity(512);
    let mut line = Vec::with_capacity(256);
    loop {
        if progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
            return Err(MF_E_OPERATION_CANCELLED);
        }
        if Instant::now() >= deadline {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        let n = net_tls::read_line_limited(reader, &mut line, MAX_HEADER_BYTES)
            .map_err(|e| map_transport_io_error(&e))?;
        if n == 0 {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        let trimmed = line
            .strip_suffix(b"\r\n")
            .or_else(|| line.strip_suffix(b"\n"))
            .unwrap_or(&line);
        if trimmed.is_empty() {
            if block.is_empty() {
                return Err(NS_E_CONNECTION_FAILURE);
            }
            return Ok(block);
        }
        if block.len() + line.len() > MAX_HEADER_BYTES {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        block.extend_from_slice(&line);
    }
}

fn parse_http_headers(block: &[u8]) -> Result<(u16, Vec<(String, String)>), HRESULT> {
    let text = String::from_utf8_lossy(block);
    let mut lines = text.split('\n');
    let status_line = lines
        .next()
        .ok_or(NS_E_CONNECTION_FAILURE)?
        .trim_end_matches('\r');
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("").trim();
    let code_str = parts.next().unwrap_or("").trim();
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") || code_str.len() != 3 {
        return Err(NS_E_CONNECTION_FAILURE);
    }
    let status: u16 = code_str.parse().map_err(|_| NS_E_CONNECTION_FAILURE)?;
    if !(100..=599).contains(&status) {
        return Err(NS_E_CONNECTION_FAILURE);
    }

    let mut headers: Vec<(String, String)> = Vec::new();
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or(NS_E_CONNECTION_FAILURE)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        let value = value.trim();
        // Accept exactly one unambiguous framing mechanism. In particular,
        // malformed lengths must not silently turn into read-until-EOF.
        if name.eq_ignore_ascii_case("Content-Length") || name.eq_ignore_ascii_case("Transfer-Encoding") {
            if header_value(&headers, "Content-Length").is_some()
                || header_value(&headers, "Transfer-Encoding").is_some()
            {
                return Err(NS_E_CONNECTION_FAILURE);
            }
            if name.eq_ignore_ascii_case("Content-Length") {
                if !value.bytes().all(|b| b.is_ascii_digit()) || value.parse::<usize>().is_err() {
                    return Err(NS_E_CONNECTION_FAILURE);
                }
            } else if !value.eq_ignore_ascii_case("chunked") {
                return Err(NS_E_CONNECTION_FAILURE);
            }
        }
        headers.push((name.to_string(), value.to_string()));
    }
    Ok((status, headers))
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn read_exact_bounded(
    reader: &mut BufReader<impl Read>,
    len: usize,
    progress: &Progress,
    deadline: Instant,
) -> Result<Vec<u8>, HRESULT> {
    if len > MAX_BODY_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut out = Vec::new();
    if out.try_reserve(len.min(64 * 1024)).is_err() {
        return Err(E_OUTOFMEMORY);
    }
    let mut remaining = len;
    let mut scratch = [0u8; 8192];
    while remaining > 0 {
        if progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
            return Err(MF_E_OPERATION_CANCELLED);
        }
        if Instant::now() >= deadline {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        let want = remaining.min(scratch.len());
        match reader.read(&mut scratch[..want]) {
            Ok(0) => return Err(NS_E_CONNECTION_FAILURE),
            Ok(n) => {
                if out.try_reserve(n).is_err() {
                    return Err(E_OUTOFMEMORY);
                }
                out.extend_from_slice(&scratch[..n]);
                remaining -= n;
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(ref e) => return Err(map_transport_io_error(e)),
        }
    }
    Ok(out)
}

fn read_eof_bounded(
    reader: &mut BufReader<impl Read>,
    progress: &Progress,
    deadline: Instant,
) -> Result<Vec<u8>, HRESULT> {
    let mut out = Vec::new();
    let mut scratch = [0u8; 8192];
    loop {
        if progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
            return Err(MF_E_OPERATION_CANCELLED);
        }
        if Instant::now() >= deadline {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        match reader.read(&mut scratch) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > MAX_BODY_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                if out.try_reserve(n).is_err() {
                    return Err(E_OUTOFMEMORY);
                }
                out.extend_from_slice(&scratch[..n]);
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(ref e) => return Err(map_transport_io_error(e)),
        }
    }
}

unsafe fn fetch_loopback_http(
    initial: &ParsedLoopbackUrl,
    expect_secure: bool,
    ssl_mgr: Option<&Arc<GuestComRef>>,
    progress: &Progress,
) -> Result<FetchedHttpResponse, HRESULT> {
    let mut current = initial.clone();
    let deadline = Instant::now() + FETCH_DEADLINE;

    for hop in 0..=MAX_REDIRECTS {
        if progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
            return Err(MF_E_OPERATION_CANCELLED);
        }
        if Instant::now() >= deadline {
            return Err(NS_E_CONNECTION_FAILURE);
        }
        if wininet_offline() {
            return Err(NS_E_CONNECTION_FAILURE);
        }

        let addr = SocketAddr::new(current.connect_ip, current.port);
        let tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
            .map_err(|e| map_transport_io_error(&e))?;
        let _ = tcp.set_nodelay(true);
        let socket = FetchSocket { tcp, progress, deadline };

        let mut stream: Box<dyn FetchStream + '_> = if current.secure {
            let tls_cfg = build_https_client_config(ssl_mgr, &current.effective_url)?;
            let server = ServerName::try_from(current.host.clone()).map_err(|_| E_INVALIDARG)?;
            let conn = rustls::ClientConnection::new(tls_cfg, server)
                .map_err(|_| hresult_from_win32(ERROR_WINHTTP_SECURE_CHANNEL_ERROR))?;
            Box::new(rustls::StreamOwned::new(conn, socket))
        } else {
            Box::new(socket)
        };

        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            current.request_target, current.authority, MF_HTTP_USER_AGENT
        );
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|e| map_transport_io_error(&e))?;

        let mut reader = BufReader::new(stream);
        let mut status = 0u16;
        let mut headers = Vec::new();
        let mut got_final = false;
        for _ in 0..MAX_INTERIM_RESPONSES {
            let block = read_header_block(&mut reader, progress, deadline)?;
            let (code, hdrs) = parse_http_headers(&block)?;
            if (100..200).contains(&code) && code != 101 {
                continue;
            }
            status = code;
            headers = hdrs;
            got_final = true;
            break;
        }
        if !got_final {
            return Err(NS_E_CONNECTION_FAILURE);
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = header_value(&headers, "Location") else {
                return Err(NS_E_CONNECTION_FAILURE);
            };
            if hop >= MAX_REDIRECTS {
                return Err(NS_E_CONNECTION_FAILURE);
            }
            let base_scheme = if current.secure { "https" } else { "http" };
            let resolved = net_tls::resolve_redirect_url(
                base_scheme,
                &current.host,
                Some(current.port),
                &current.request_target,
                location,
            )
            .ok_or(NS_E_CONNECTION_FAILURE)?;
            // Re-validate strict loopback and scheme policy (no remote redirect,
            // no HTTPS->HTTP downgrade, no cross-scheme switch).
            let next = parse_loopback_http_url(&resolved, expect_secure)
                .map_err(|_| NS_E_CONNECTION_FAILURE)?;
            current = next;
            continue;
        }

        let status_hr = map_http_status(status);
        if status_hr < 0 {
            return Err(status_hr);
        }

        let content_type = header_value(&headers, "Content-Type")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let last_modified = header_value(&headers, "Last-Modified")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let body = if net_tls::is_chunked_encoding(&headers) {
            let mut body_out = Vec::new();
            let mut chunk_err: Option<HRESULT> = None;
            let res = net_tls::read_chunked_body_streaming(&mut reader, MAX_BODY_BYTES, |chunk| {
                if progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
                    chunk_err = Some(MF_E_OPERATION_CANCELLED);
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                }
                if Instant::now() >= deadline {
                    chunk_err = Some(NS_E_CONNECTION_FAILURE);
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "fetch deadline"));
                }
                if body_out.len().saturating_add(chunk.len()) > MAX_BODY_BYTES
                    || body_out.try_reserve(chunk.len()).is_err()
                {
                    chunk_err = Some(E_OUTOFMEMORY);
                    return Err(io::Error::new(io::ErrorKind::OutOfMemory, "body too large"));
                }
                body_out.extend_from_slice(chunk);
                Ok(())
            });
            if let Some(hr) = chunk_err {
                return Err(hr);
            }
            if let Err(e) = res {
                return Err(if e.kind() == io::ErrorKind::InvalidData {
                    NS_E_CONNECTION_FAILURE
                } else {
                    map_transport_io_error(&e)
                });
            }
            body_out
        } else if let Some(cl) = net_tls::parse_content_length(&headers) {
            read_exact_bounded(&mut reader, cl, progress, deadline)?
        } else {
            read_eof_bounded(&mut reader, progress, deadline)?
        };

        return Ok(FetchedHttpResponse {
            effective_url: current.effective_url,
            content_type,
            last_modified,
            body,
        });
    }

    Err(NS_E_CONNECTION_FAILURE)
}

unsafe fn parse_http_last_modified(raw: &str) -> Option<[u8; 8]> {
    let wide = encode_wide_z(raw);
    let mut st = SYSTEMTIME::default();
    if InternetTimeToSystemTimeW(wide.as_ptr(), &mut st, 0) == 0 {
        return None;
    }
    let mut ft = FILETIME::default();
    if SystemTimeToFileTime(&st, &mut ft) == 0 {
        return None;
    }
    Some(ft.to_u64().to_le_bytes())
}

// ============================================================================
// HttpSchemePlugin State, Cancel Cookie, Async Work & Completion
// ============================================================================

struct HttpSchemeState {
    id: u64,
    secure: bool,
}

impl HttpSchemeState {
    fn new(secure: bool) -> Self {
        Self {
            id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
            secure,
        }
    }
}

struct Progress {
    phase: AtomicU8,
}

struct CancelCookieState {
    owner_id: u64,
    progress: Arc<Progress>,
}

struct ResolvedObject {
    kind: u32,
    object: ComPtr,
}

struct Completion {
    owner_id: u64,
    output: Mutex<Option<Result<ResolvedObject, HRESULT>>>,
}

struct WorkJob {
    owner_id: u64,
    secure: bool,
    progress: Arc<Progress>,
    parsed_url: ParsedLoopbackUrl,
    flags: u32,
    props: Option<GuestComRef>,
    callback: GuestComRef,
    state: Option<Arc<GuestComRef>>,
    _permit: PendingAsyncPermit,
}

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

unsafe extern "win64" fn work_job_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_WORK_JOBS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback], writable_guest)
}

unsafe extern "win64" fn work_job_add_ref(this: *mut c_void) -> u32 {
    LIVE_WORK_JOBS.add_ref(this)
}

unsafe extern "win64" fn work_job_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_WORK_JOBS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn work_job_get_parameters(
    this: *mut c_void,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    if LIVE_WORK_JOBS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe fn open_http_target(job: &WorkJob) -> Result<ResolvedObject, HRESULT> {
    let ssl_mgr = if job.secure {
        job.props.as_ref().and_then(|p| extract_ssl_cert_manager(p))
    } else {
        None
    };

    let fetched = fetch_loopback_http(
        &job.parsed_url,
        job.secure,
        ssl_mgr.as_ref(),
        &job.progress,
    )?;

    let ro_stream_raw = LIVE_RO_STREAMS.alloc(
        ro_stream_vtable(),
        Arc::new(ReadOnlyMemStream {
            data: Arc::new(fetched.body),
            pos: Mutex::new(0),
        }),
    )?;
    let mut bs_raw: *mut c_void = null_mut();
    let hr = MFCreateMFByteStreamOnStream(ro_stream_raw, &mut bs_raw);
    let (_, dropped_stream) = LIVE_RO_STREAMS.release(ro_stream_raw);
    drop(dropped_stream);
    if hr < 0 {
        return Err(hr);
    }
    let Some(byte_stream) = ComPtr::from_raw(bs_raw) else {
        return Err(E_UNEXPECTED);
    };

    let effective_url_w = encode_wide_z(&fetched.effective_url);
    let content_type_w = encode_wide_z(
        fetched
            .content_type
            .as_deref()
            .unwrap_or("application/octet-stream"),
    );

    let mut attr_raw: *mut c_void = null_mut();
    if com_call_qi(byte_stream.as_ptr(), &IID_IMFAttributes, &mut attr_raw) >= 0 {
        if let Some(attrs) = ComPtr::from_raw(attr_raw) {
            let _ = com_call_slot(
                attrs.as_ptr(),
                19, // IMFAttributes::DeleteItem
                &MF_BYTESTREAM_ORIGIN_NAME as *const Guid as u64,
                0,
                0,
            );
            let _ = com_call_slot(
                attrs.as_ptr(),
                25, // IMFAttributes::SetString
                &MF_BYTESTREAM_EFFECTIVE_URL as *const Guid as u64,
                effective_url_w.as_ptr() as u64,
                0,
            );
            let _ = com_call_slot(
                attrs.as_ptr(),
                25, // IMFAttributes::SetString
                &MF_BYTESTREAM_CONTENT_TYPE as *const Guid as u64,
                content_type_w.as_ptr() as u64,
                0,
            );
            if let Some(lm) = fetched
                .last_modified
                .as_deref()
                .and_then(|s| parse_http_last_modified(s))
            {
                let _ = com_call_slot(
                    attrs.as_ptr(),
                    26, // IMFAttributes::SetBlob
                    &MF_BYTESTREAM_LAST_MODIFIED_TIME as *const Guid as u64,
                    lm.as_ptr() as u64,
                    lm.len() as u64,
                );
            }
        }
    }

    if (job.flags & MF_RESOLUTION_MEDIASOURCE) != 0 {
        let resolver = receive_com(|out| MFCreateSourceResolver(out))?;
        let props_ptr = match &job.props {
            Some(p) => {
                validate_unknown_slots(p.as_ptr())?;
                p.as_ptr()
            }
            None => null_mut(),
        };
        let mut obj_type: u32 = MF_OBJECT_INVALID;
        let mut obj_raw: *mut c_void = null_mut();
        let args = [
            byte_stream.as_ptr() as u64,
            effective_url_w.as_ptr() as u64,
            job.flags as u64,
            props_ptr as u64,
            (&raw mut obj_type) as u64,
            (&raw mut obj_raw) as u64,
        ];
        let hr =
            com_call_slot_raw(resolver.as_ptr(), 4, &args).map_or(E_UNEXPECTED, |v| v as HRESULT);
        drop(resolver);
        drop(byte_stream);
        if hr < 0 {
            return Err(hr);
        }
        let Some(object) = ComPtr::from_raw(obj_raw) else {
            return Err(E_UNEXPECTED);
        };
        return Ok(ResolvedObject {
            kind: if obj_type == MF_OBJECT_INVALID {
                MF_OBJECT_MEDIASOURCE
            } else {
                obj_type
            },
            object,
        });
    }

    Ok(ResolvedObject {
        kind: MF_OBJECT_BYTESTREAM,
        object: byte_stream,
    })
}

unsafe extern "win64" fn work_job_invoke(this: *mut c_void, _result: *mut c_void) -> HRESULT {
    let Some(job) = LIVE_WORK_JOBS.pin(this) else {
        return E_INVALIDARG;
    };
    let mut output = if job.progress.phase.load(Ordering::Acquire) == PHASE_CANCELLED {
        Err(MF_E_OPERATION_CANCELLED)
    } else {
        open_http_target(&job)
    };
    match job.progress.phase.swap(PHASE_COMPLETED, Ordering::AcqRel) {
        PHASE_CANCELLED => output = Err(MF_E_OPERATION_CANCELLED),
        PHASE_COMPLETED => return E_UNEXPECTED,
        _ => {}
    }

    if validate_async_callback(job.callback.as_ptr(), E_POINTER).is_err() {
        return E_POINTER;
    }
    let state_lease: Option<Arc<dyn StateLease>> = match &job.state {
        Some(st) => {
            if validate_unknown_slots(st.as_ptr()).is_err() {
                return E_POINTER;
            }
            Some(Arc::clone(st) as Arc<dyn StateLease>)
        }
        None => None,
    };

    let obj_ptr = output.as_ref().map_or(null_mut(), |o| o.object.as_ptr());
    let mut res_raw: *mut c_void = null_mut();
    let hr = create_leased_result(obj_ptr, job.callback.as_ptr(), state_lease, &mut res_raw);
    if hr < 0 {
        return hr;
    }
    let Some(async_res) = ComPtr::from_raw(res_raw) else {
        return E_UNEXPECTED;
    };
    if let Err(err_hr) = &output {
        let _ = com_call_slot(async_res.as_ptr(), 5, *err_hr as u32 as u64, 0, 0);
    }
    let Some(ext) = async_extension(async_res.as_ptr()) else {
        return E_UNEXPECTED;
    };
    let entry = Completion {
        owner_id: job.owner_id,
        output: Mutex::new(Some(output)),
    };
    if ext.set(Box::new(entry)).is_err() {
        return E_UNEXPECTED;
    }
    if validate_async_callback(job.callback.as_ptr(), E_POINTER).is_err() {
        return E_POINTER;
    }
    MFInvokeCallback(async_res.as_ptr())
}

fn work_job_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            work_job_qi as *const () as usize,
            work_job_add_ref as *const () as usize,
            work_job_release as *const () as usize,
            work_job_get_parameters as *const () as usize,
            work_job_invoke as *const () as usize,
        ]
    })
}

// ============================================================================
// IMFSchemeHandler (slots 0..6)
// ============================================================================

unsafe extern "win64" fn http_scheme_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_HTTP_PLUGINS.query_interface(this, riid, ppv, &[IID_IMF_SCHEME_HANDLER], writable_guest)
}

unsafe extern "win64" fn http_scheme_add_ref(this: *mut c_void) -> u32 {
    LIVE_HTTP_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn http_scheme_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_HTTP_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn http_scheme_begin_create_object(
    this: *mut c_void,
    pwsz_url: *const u16,
    dw_flags: u32,
    p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    if !pp_cancel_cookie.is_null() && write_checked(pp_cancel_cookie, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(plugin) = LIVE_HTTP_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if pwsz_url.is_null() || p_callback.is_null() {
        return E_POINTER;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        == (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM)
        || (dw_flags & (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE))
            == (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE)
    {
        return MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS;
    }
    if (dw_flags & MF_RESOLUTION_WRITE) != 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = validate_async_callback(p_callback, E_POINTER) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(p_props) {
        return hr;
    }
    let url_str = match read_guest_wide(pwsz_url, MAX_URL_CHARS) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let parsed_url = match parse_loopback_http_url(&url_str, plugin.secure) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Retain guest COM references with post-reentry vtable revalidation.
    let cb_ref = match GuestComRef::retain_callback(p_callback, E_POINTER) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let state_ref = if punk_state.is_null() {
        None
    } else {
        if let Err(hr) = validate_optional_unknown(punk_state) {
            return hr;
        }
        let retained = match GuestComRef::retain_unknown(punk_state) {
            Ok(r) => Arc::new(r),
            Err(hr) => return hr,
        };
        if let Err(hr) = validate_async_callback(cb_ref.as_ptr(), E_POINTER) {
            return hr;
        }
        Some(retained)
    };
    let props_ref = if p_props.is_null() {
        None
    } else {
        if let Err(hr) = validate_optional_unknown(p_props) {
            return hr;
        }
        let retained = match GuestComRef::retain_unknown(p_props) {
            Ok(r) => r,
            Err(hr) => return hr,
        };
        if let Err(hr) = validate_async_callback(cb_ref.as_ptr(), E_POINTER) {
            return hr;
        }
        Some(retained)
    };

    // Revalidate cancel-cookie slot after all guest AddRef reentry.
    if !pp_cancel_cookie.is_null() && !writable_guest(pp_cancel_cookie) {
        return E_POINTER;
    }

    let progress = Arc::new(Progress {
        phase: AtomicU8::new(PHASE_REQUESTED),
    });

    let cookie_raw = if pp_cancel_cookie.is_null() {
        null_mut()
    } else {
        match LIVE_CANCEL_COOKIES.alloc(
            cancel_cookie_vtable(),
            Arc::new(CancelCookieState {
                owner_id: plugin.id,
                progress: Arc::clone(&progress),
            }),
        ) {
            Ok(c) => c,
            Err(hr) => return hr,
        }
    };

    let job = Arc::new(WorkJob {
        owner_id: plugin.id,
        secure: plugin.secure,
        progress: Arc::clone(&progress),
        parsed_url,
        flags: dw_flags,
        props: props_ref,
        callback: cb_ref,
        state: state_ref,
        _permit: permit,
    });

    let worker_raw = match LIVE_WORK_JOBS.alloc(work_job_vtable(), job) {
        Ok(w) => w,
        Err(hr) => {
            if !cookie_raw.is_null() {
                drop(LIVE_CANCEL_COOKIES.revoke(cookie_raw));
            }
            return hr;
        }
    };

    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker_raw, null_mut());
    let (_, dropped_worker) = LIVE_WORK_JOBS.release(worker_raw);
    drop(dropped_worker);

    if hr < 0 {
        if !cookie_raw.is_null() {
            drop(LIVE_CANCEL_COOKIES.revoke(cookie_raw));
        }
        return hr;
    }

    if !pp_cancel_cookie.is_null() && write_checked(pp_cancel_cookie, cookie_raw).is_err() {
        progress.phase.store(PHASE_CANCELLED, Ordering::Release);
        drop(LIVE_CANCEL_COOKIES.revoke(cookie_raw));
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn http_scheme_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_HTTP_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    if !writable_guest(p_object_type) || !writable_guest(pp_object) {
        return E_POINTER;
    }
    if spans_overlap(p_object_type as usize, 4, pp_object as usize, 8) {
        return E_INVALIDARG;
    }
    p_object_type.write_unaligned(MF_OBJECT_INVALID);
    pp_object.write_unaligned(null_mut());

    let Some(pinned_result) = pin_native_result(p_result) else {
        return MF_E_UNEXPECTED;
    };
    let Some(done) = async_extension(pinned_result.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<Completion>())
    else {
        return MF_E_UNEXPECTED;
    };
    if done.owner_id != plugin.id {
        return MF_E_UNEXPECTED;
    }
    let entry = done.output.lock().unwrap_or_else(|e| e.into_inner()).take();
    match entry {
        Some(Ok(resolved)) => {
            if !writable_guest(p_object_type) || !writable_guest(pp_object) {
                drop(resolved);
                return E_POINTER;
            }
            p_object_type.write_unaligned(resolved.kind);
            pp_object.write_unaligned(resolved.object.into_raw());
            S_OK
        }
        Some(Err(hr)) => hr,
        None => MF_E_UNEXPECTED,
    }
}

unsafe extern "win64" fn http_scheme_cancel_object_creation(
    this: *mut c_void,
    p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_HTTP_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_cancel_cookie.is_null() {
        return E_POINTER;
    }
    let Some(cookie) = LIVE_CANCEL_COOKIES.pin(p_cancel_cookie) else {
        return MF_E_UNEXPECTED;
    };
    if cookie.owner_id != plugin.id {
        return MF_E_UNEXPECTED;
    }
    match cookie.progress.phase.compare_exchange(
        PHASE_REQUESTED,
        PHASE_CANCELLED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => S_OK,
        Err(_) => MF_E_UNEXPECTED,
    }
}

fn http_scheme_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            http_scheme_qi as *const () as usize,
            http_scheme_add_ref as *const () as usize,
            http_scheme_release as *const () as usize,
            http_scheme_begin_create_object as *const () as usize,
            http_scheme_end_create_object as *const () as usize,
            http_scheme_cancel_object_creation as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Exports (`mf.dll`)
// ============================================================================

unsafe fn create_http_scheme_plugin(
    secure: bool,
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppv_handler) {
        return E_POINTER;
    }
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv_handler.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv_handler.write_unaligned(null_mut());
    if iid != IID_IUnknown && iid != IID_IMF_SCHEME_HANDLER {
        return E_NOINTERFACE;
    }
    let raw = match LIVE_HTTP_PLUGINS.alloc(
        http_scheme_vtable(),
        Arc::new(HttpSchemeState::new(secure)),
    ) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_handler, raw).is_err() {
        drop(LIVE_HTTP_PLUGINS.revoke(raw));
        return E_POINTER;
    }
    S_OK
}

/// `STDAPI MFCreateHttpSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
pub unsafe extern "win64" fn MFCreateHttpSchemePlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    create_http_scheme_plugin(false, riid, ppv_handler)
}

/// `STDAPI MFCreateSecureHttpSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
pub unsafe extern "win64" fn MFCreateSecureHttpSchemePlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    create_http_scheme_plugin(true, riid, ppv_handler)
}

// ============================================================================
// Serial Native Unit Tests (must remain strictly at bottom for build.rs)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_release, com_release, qi_helper, ComObj};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::mf::IID_IMFMediaSource;
    use crate::misc::mfplat::MF_E_ATTRIBUTENOTFOUND;
    use crate::misc::mfreadwrite::IID_IMFByteStream;
    use crate::misc::propsys::PSCreateMemoryPropertyStore;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::{ServerConfig, ServerConnection};
    use std::net::TcpListener;
    use std::ptr::null;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;

    static SERIAL: Mutex<()> = Mutex::new(());

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const MFBYTESTREAM_IS_READABLE: u32 = 0x0000_0001;
    const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
    const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;

    // Deterministic Ed25519 leaf cert (SAN=DNS:test.example.com, IP:127.0.0.1,
    // valid 2020-01-01..2095-01-01) and matching PKCS#8 private key for offline
    // loopback TLS verification tests.
    const TEST_LEAF_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x82, 0x30, 0x82, 0x01, 0x34, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02,
        0x10, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A,
        0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74,
        0x6F, 0x72, 0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D,
        0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F,
        0x32, 0x30, 0x39, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A,
        0x30, 0x1B, 0x31, 0x19, 0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x74, 0x65,
        0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30,
        0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x03, 0x21, 0x00, 0x64, 0x12, 0x69, 0x0A,
        0x76, 0x96, 0x67, 0x9F, 0x8D, 0x7E, 0x53, 0xCE, 0x59, 0xA0, 0x95, 0x62, 0x95, 0xED, 0xFE,
        0xBF, 0xBA, 0xD1, 0xB8, 0xCE, 0x98, 0x10, 0x3C, 0xE7, 0xFE, 0x3D, 0x15, 0x04, 0xA3, 0x81,
        0x96, 0x30, 0x81, 0x93, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x04, 0x02, 0x30, 0x00,
        0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x07,
        0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2B,
        0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55, 0x1D, 0x11, 0x04,
        0x1A, 0x30, 0x18, 0x82, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70,
        0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x30, 0x1D, 0x06,
        0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x13, 0xAF, 0xD3, 0x84, 0xCA, 0xC2, 0x1E,
        0xC9, 0x60, 0x11, 0xE3, 0x10, 0x7F, 0x67, 0x39, 0x27, 0xB5, 0xCF, 0x48, 0x10, 0x30, 0x1F,
        0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0xDE, 0x3C, 0xDD, 0x00,
        0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA, 0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85,
        0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x03, 0x41, 0x00, 0x6E, 0x85, 0x65, 0xC4,
        0x03, 0x91, 0xBC, 0x68, 0x8A, 0x98, 0xFD, 0xC1, 0xC0, 0x3F, 0x33, 0xA2, 0xEF, 0x34, 0x3F,
        0x39, 0xB7, 0x15, 0x6B, 0xFF, 0xD3, 0xEB, 0xC9, 0xB4, 0xE1, 0x7F, 0xD7, 0x3D, 0x21, 0xC1,
        0x27, 0x5C, 0xE9, 0xE2, 0xD5, 0x0C, 0xED, 0xAF, 0x45, 0x39, 0x22, 0x06, 0x8C, 0x32, 0x4C,
        0x68, 0xFD, 0xFB, 0xF5, 0x62, 0xA9, 0x6F, 0x73, 0x38, 0xBA, 0x01, 0x47, 0x14, 0x74, 0x03,
    ];

    const TEST_LEAF_KEY_PKCS8_DER: &[u8] = &[
        0x30, 0x2E, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20, 0xA6, 0xD8, 0x4E, 0xD4, 0x73, 0x80, 0x73, 0x52, 0xB6, 0x85, 0x95, 0x39, 0xA7, 0x4E,
        0x3C, 0x72, 0x3B, 0x17, 0xDC, 0xB7, 0x50, 0x23, 0xA5, 0x51, 0x8A, 0x09, 0x95, 0x99, 0xEB,
        0xE0, 0x91, 0x9A,
    ];

    type TestCallback = ComObj<mpsc::Sender<ComPtr>>;

    unsafe extern "win64" fn cb_qi(
        this: *mut TestCallback,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn cb_params(
        _this: *mut TestCallback,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn cb_invoke(this: *mut TestCallback, result: *mut c_void) -> HRESULT {
        let Some(result) = ComPtr::retain(result) else {
            return E_POINTER;
        };
        TestCallback::inner(this)
            .send(result)
            .map_or(E_UNEXPECTED, |_| S_OK)
    }

    fn test_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                cb_qi as *const () as usize,
                com_add_ref::<mpsc::Sender<ComPtr>> as *const () as usize,
                com_release::<mpsc::Sender<ComPtr>> as *const () as usize,
                cb_params as *const () as usize,
                cb_invoke as *const () as usize,
            ]
        })
    }

    struct MockSslMgrState {
        override_auto: i32,
        accept_cert: bool,
        expected_der: Vec<u8>,
        policy_called: AtomicBool,
        cert_called: AtomicBool,
        cert_matched: AtomicBool,
    }

    type MockSslMgr = ComObj<MockSslMgrState>;

    unsafe extern "win64" fn ssl_mgr_qi(
        this: *mut MockSslMgr,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IMF_SSL_CERTIFICATE_MANAGER])
    }

    unsafe extern "win64" fn ssl_mgr_notimpl(_this: *mut MockSslMgr) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn ssl_mgr_get_policy(
        this: *mut MockSslMgr,
        _url: *const u16,
        pf_override: *mut i32,
        pf_client_avail: *mut i32,
    ) -> HRESULT {
        let st = MockSslMgr::inner(this);
        st.policy_called.store(true, Ordering::Release);
        if !pf_override.is_null() {
            pf_override.write_unaligned(st.override_auto);
        }
        if !pf_client_avail.is_null() {
            pf_client_avail.write_unaligned(0);
        }
        S_OK
    }

    unsafe extern "win64" fn ssl_mgr_on_server_cert(
        this: *mut MockSslMgr,
        _url: *const u16,
        pb_data: *const u8,
        cb_data: u32,
        pf_is_good: *mut i32,
    ) -> HRESULT {
        let st = MockSslMgr::inner(this);
        st.cert_called.store(true, Ordering::Release);
        let got = if !pb_data.is_null() && cb_data > 0 {
            std::slice::from_raw_parts(pb_data, cb_data as usize)
        } else {
            &[]
        };
        let matched = got == st.expected_der.as_slice();
        st.cert_matched.store(matched, Ordering::Release);
        if !pf_is_good.is_null() {
            pf_is_good.write_unaligned(if st.accept_cert && matched { 1 } else { 0 });
        }
        S_OK
    }

    fn mock_ssl_mgr_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                ssl_mgr_qi as *const () as usize,
                com_add_ref::<MockSslMgrState> as *const () as usize,
                com_release::<MockSslMgrState> as *const () as usize,
                ssl_mgr_notimpl as *const () as usize,
                ssl_mgr_notimpl as *const () as usize,
                ssl_mgr_notimpl as *const () as usize,
                ssl_mgr_get_policy as *const () as usize,
                ssl_mgr_on_server_cert as *const () as usize,
            ]
        })
    }

    struct OfflineGuard(Option<String>);

    impl OfflineGuard {
        fn set(val: &str) -> Self {
            let prev = std::env::var("PORT_OFFLINE").ok();
            std::env::set_var("PORT_OFFLINE", val);
            Self(prev)
        }
    }

    impl Drop for OfflineGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("PORT_OFFLINE", v),
                None => std::env::remove_var("PORT_OFFLINE"),
            }
        }
    }

    fn synth_wave() -> Vec<u8> {
        let mut bytes = b"RIFF\x36\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0".to_vec();
        bytes.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
        bytes.extend_from_slice(b"data\x08\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08");
        assert_eq!(bytes.len(), 62);
        bytes
    }

    fn utf16_unaligned(s: &str) -> Vec<u8> {
        let mut buf = vec![0x5Au8];
        for unit in s.encode_utf16().chain([0]) {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        buf
    }

    unsafe fn make_ssl_props(mgr_ptr: *mut c_void) -> ComPtr {
        let mut ps_raw: *mut c_void = null_mut();
        assert_eq!(
            PSCreateMemoryPropertyStore(IID_I_PROPERTY_STORE.to_bytes().as_ptr(), &mut ps_raw),
            S_OK
        );
        let ps = ComPtr::from_raw(ps_raw).unwrap();
        let key = PropertyKey {
            fmtid: MFNETSOURCE_SSLCERTIFICATE_MANAGER,
            pid: 0,
        };
        let mut pv = [0u8; 24];
        pv[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
        (pv.as_mut_ptr().add(8).cast::<*mut c_void>()).write_unaligned(mgr_ptr);
        assert_eq!(
            com_call_slot(
                ps.as_ptr(),
                6, // IPropertyStore::SetValue
                (&key as *const PropertyKey) as u64,
                pv.as_ptr() as u64,
                0,
            ),
            S_OK
        );
        ps
    }

    unsafe fn get_attr_string(attrs: *mut c_void, key: &Guid) -> Result<String, HRESULT> {
        let mut len = 0u32;
        let hr = com_call_slot(
            attrs,
            11, // GetStringLength
            key as *const Guid as u64,
            (&raw mut len) as u64,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
        let mut buf = vec![0u16; len as usize + 1];
        let mut written = 0u32;
        let args = [
            key as *const Guid as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            (&raw mut written) as u64,
        ];
        let hr = com_call_slot_raw(attrs, 12, &args).unwrap() as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }

    #[test]
    fn factories_validate_unaligned_aliasing_and_guard_pages() {
        let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let pair = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!pair.is_null());
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(pair.add(PAGE_STRIDE).cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );
            let ro = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!ro.is_null());
            assert_ne!(VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old), 0);

            for factory in [
                MFCreateHttpSchemePlugin as unsafe extern "win64" fn(*const Guid, *mut *mut c_void) -> HRESULT,
                MFCreateSecureHttpSchemePlugin,
            ] {
                assert_eq!(factory(&IID_IMF_SCHEME_HANDLER, null_mut()), E_INVALIDARG);
                assert_eq!(factory(&IID_IMF_SCHEME_HANDLER, ro.cast()), E_POINTER);
                assert_eq!(
                    factory(&IID_IMF_SCHEME_HANDLER, pair.add(PAGE_STRIDE - 4).cast()),
                    E_POINTER
                );

                let mut out: *mut c_void = 1usize as *mut c_void;
                assert_eq!(factory(null(), &mut out), E_POINTER);
                assert!(out.is_null());
                out = 1usize as *mut c_void;
                assert_eq!(factory(pair.add(PAGE_STRIDE - 8).cast(), &mut out), E_POINTER);
                assert!(out.is_null());

                out = 1usize as *mut c_void;
                assert_eq!(factory(&IID_IMFAttributes, &mut out), E_NOINTERFACE);
                assert!(out.is_null());

                // Unaligned IID & output slot with canaries + aliasing riid == ppv.
                let mut iid_raw = [0xAAu8; 18];
                iid_raw[1..17].copy_from_slice(&IID_IMF_SCHEME_HANDLER.to_bytes());
                let mut out_raw = [0xCCu8; 10];
                let out_ptr = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
                assert_eq!(factory(iid_raw.as_ptr().add(1).cast(), out_ptr), S_OK);
                assert_eq!((out_raw[0], out_raw[9]), (0xCC, 0xCC));
                let handler = out_ptr.read_unaligned();
                assert!(!handler.is_null());

                // Self-alias QI (riid == ppv) must snapshot riid before zeroing *ppv.
                let mut alias_buf = [0u8; 18];
                alias_buf[1..17].copy_from_slice(&IID_IUnknown.to_bytes());
                let alias_ptr = alias_buf.as_mut_ptr().add(1);
                assert_eq!(
                    com_call_qi(handler, alias_ptr.cast(), alias_ptr.cast()),
                    S_OK
                );
                let unk = alias_ptr.cast::<*mut c_void>().read_unaligned();
                assert_eq!(unk, handler);
                assert_eq!(com_call_release(unk), 1);
                assert_eq!(com_call_release(handler), 0);
            }

            VirtualFree(pair.cast(), 0, MEM_RELEASE);
            VirtualFree(ro.cast(), 0, MEM_RELEASE);
        }
    }

    #[test]
    fn reject_ambiguous_or_incomplete_media_responses() {
        for fields in [
            "Content-Length: -1",
            "Content-Length: 18446744073709551616",
            "Content-Length: 1\r\nContent-Length: 2",
            "Transfer-Encoding: chunked\r\nContent-Length: 3",
            "Transfer-Encoding: gzip, chunked",
        ] {
            let header = format!("HTTP/1.1 200 OK\r\n{fields}\r\n");
            assert_eq!(parse_http_headers(header.as_bytes()), Err(NS_E_CONNECTION_FAILURE));
        }
        let progress = Progress { phase: AtomicU8::new(PHASE_REQUESTED) };
        let mut reader = BufReader::new(&b"abc"[..]);
        assert_eq!(
            read_exact_bounded(&mut reader, 4, &progress, Instant::now() + FETCH_DEADLINE),
            Err(NS_E_CONNECTION_FAILURE)
        );
    }

    #[test]
    fn http_plugin_resolves_loopback_stream_redirects_chunked_and_media_source() {
        let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let wave = synth_wave();
        let wave_srv = wave.clone();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..6 {
                let Ok((mut sock, peer)) = listener.accept() else {
                    break;
                };
                assert!(peer.ip().is_loopback());
                let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = sock.set_write_timeout(Some(Duration::from_secs(5)));
                let mut req = Vec::with_capacity(512);
                let mut buf = [0u8; 512];
                while req.len() < 2048 && !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let req_text = String::from_utf8_lossy(&req);
                let first = req_text.lines().next().unwrap_or("");
                if first.starts_with("GET /redir ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /clip.wav\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes());
                } else if first.starts_with("GET /clip.wav ") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        wave_srv.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes());
                    let _ = sock.write_all(&wave_srv);
                } else if first.starts_with("GET /chunked ") {
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/x-test\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nHello\r\n6\r\n World\r\n0\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes());
                } else if first.starts_with("GET /missing ") {
                    let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes());
                } else if first.starts_with("GET /escape ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: http://outside.invalid/clip.wav\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes());
                }
                let _ = sock.flush();
            }
        });

        unsafe {
            let handler =
                receive_com(|out| MFCreateHttpSchemePlugin(&IID_IMF_SCHEME_HANDLER, out)).unwrap();
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(test_cb_vtable(), tx).cast()).unwrap();

            // Negative scheme / host / flag checks (synchronous, zero network).
            for bad in [
                "https://127.0.0.1:443/clip.wav",
                "file:///C:/clip.wav",
                "http://example.invalid/clip.wav",
                "http://198.51.100.1/clip.wav",
            ] {
                let u = utf16_unaligned(bad);
                assert_eq!(
                    com_call_slot_raw(
                        handler.as_ptr(),
                        3,
                        &[u.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                    )
                    .unwrap() as HRESULT,
                    MF_E_UNSUPPORTED_SCHEME
                );
            }
            let write_url = utf16_unaligned(&format!("http://127.0.0.1:{port}/clip.wav"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[
                        write_url.as_ptr().add(1) as u64,
                        (MF_RESOLUTION_BYTESTREAM | MF_RESOLUTION_WRITE) as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );

            // 1. Redirect /redir -> /clip.wav as IMFByteStream + attributes + read-only caps.
            let redir_url = utf16_unaligned(&format!("http://127.0.0.1:{port}/redir"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[redir_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind = MF_OBJECT_INVALID;
            let mut obj_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res.as_ptr() as u64,
                    (&raw mut kind) as u64,
                    (&raw mut obj_raw) as u64,
                ),
                S_OK
            );
            assert_eq!(kind, MF_OBJECT_BYTESTREAM);
            let bs = ComPtr::from_raw(obj_raw).unwrap();
            assert!(bs.query_interface(&IID_IMFByteStream).is_ok());

            let mut caps = 0u32;
            assert_eq!(com_call_slot(bs.as_ptr(), 3, (&raw mut caps) as u64, 0, 0), S_OK);
            assert_eq!(caps & (MFBYTESTREAM_IS_READABLE | MFBYTESTREAM_IS_SEEKABLE), MFBYTESTREAM_IS_READABLE | MFBYTESTREAM_IS_SEEKABLE);
            assert_eq!(caps & MFBYTESTREAM_IS_WRITABLE, 0);

            let mut len = 0u64;
            assert_eq!(com_call_slot(bs.as_ptr(), 4, (&raw mut len) as u64, 0, 0), S_OK);
            assert_eq!(len, wave.len() as u64);

            let mut got = vec![0u8; wave.len()];
            let mut read_n = 0u32;
            assert_eq!(
                com_call_slot(
                    bs.as_ptr(),
                    9,
                    got.as_mut_ptr() as u64,
                    got.len() as u64,
                    (&raw mut read_n) as u64,
                ),
                S_OK
            );
            assert_eq!(read_n as usize, wave.len());
            assert_eq!(got, wave);

            let attrs = bs.query_interface(&IID_IMFAttributes).unwrap();
            assert_eq!(
                get_attr_string(attrs.as_ptr(), &MF_BYTESTREAM_EFFECTIVE_URL).unwrap(),
                format!("http://127.0.0.1:{port}/clip.wav")
            );
            assert_eq!(
                get_attr_string(attrs.as_ptr(), &MF_BYTESTREAM_CONTENT_TYPE).unwrap(),
                "audio/wav"
            );
            assert_eq!(
                get_attr_string(attrs.as_ptr(), &MF_BYTESTREAM_ORIGIN_NAME),
                Err(MF_E_ATTRIBUTENOTFOUND)
            );
            let mut lm_size = 0u32;
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    14, // GetBlobSize
                    &MF_BYTESTREAM_LAST_MODIFIED_TIME as *const Guid as u64,
                    (&raw mut lm_size) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(lm_size, 8);

            // 2. Chunked transfer encoding via httpd:// scheme normalization.
            let chunk_url = utf16_unaligned(&format!("httpd://127.0.0.1:{port}/chunked"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[chunk_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_c = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind_c = MF_OBJECT_INVALID;
            let mut obj_c = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res_c.as_ptr() as u64,
                    (&raw mut kind_c) as u64,
                    (&raw mut obj_c) as u64,
                ),
                S_OK
            );
            let bs_c = ComPtr::from_raw(obj_c).unwrap();
            let mut buf_c = [0u8; 11];
            let mut got_c = 0u32;
            assert_eq!(
                com_call_slot(
                    bs_c.as_ptr(),
                    9,
                    buf_c.as_mut_ptr() as u64,
                    buf_c.len() as u64,
                    (&raw mut got_c) as u64,
                ),
                S_OK
            );
            assert_eq!((got_c, &buf_c[..]), (11, b"Hello World".as_slice()));

            // 3. Resolve WAV over loopback HTTP to IMFMediaSource.
            let wav_url = utf16_unaligned(&format!("http://127.0.0.1:{port}/clip.wav"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[wav_url.as_ptr().add(1) as u64, MF_RESOLUTION_MEDIASOURCE as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_m = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind_m = MF_OBJECT_INVALID;
            let mut src_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res_m.as_ptr() as u64,
                    (&raw mut kind_m) as u64,
                    (&raw mut src_raw) as u64,
                ),
                S_OK
            );
            assert_eq!(kind_m, MF_OBJECT_MEDIASOURCE);
            let src = ComPtr::from_raw(src_raw).unwrap();
            assert!(src.query_interface(&IID_IMFMediaSource).is_ok());

            // 4. 404 -> NS_E_FILE_NOT_FOUND.
            let miss_url = utf16_unaligned(&format!("http://127.0.0.1:{port}/missing"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[miss_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_404 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind_404 = MF_OBJECT_BYTESTREAM;
            let mut obj_404 = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res_404.as_ptr() as u64,
                    (&raw mut kind_404) as u64,
                    (&raw mut obj_404) as u64,
                ),
                NS_E_FILE_NOT_FOUND
            );
            assert_eq!(kind_404, MF_OBJECT_INVALID);
            assert!(obj_404.is_null());

            // 5. Redirect to external host blocked with NS_E_CONNECTION_FAILURE.
            let esc_url = utf16_unaligned(&format!("http://127.0.0.1:{port}/escape"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[esc_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_esc = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res_esc.as_ptr() as u64,
                    (&raw mut kind_404) as u64,
                    (&raw mut obj_404) as u64,
                ),
                NS_E_CONNECTION_FAILURE
            );

            // 6. PORT_OFFLINE=1 blocks loopback HTTP cleanly.
            {
                let _offline = OfflineGuard::set("1");
                assert_eq!(
                    com_call_slot_raw(
                        handler.as_ptr(),
                        3,
                        &[wav_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                    )
                    .unwrap() as HRESULT,
                    S_OK
                );
                let res_off = rx.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(
                    com_call_slot(
                        handler.as_ptr(),
                        4,
                        res_off.as_ptr() as u64,
                        (&raw mut kind_404) as u64,
                        (&raw mut obj_404) as u64,
                    ),
                    NS_E_CONNECTION_FAILURE
                );
            }
        }
        let _ = server.join();
    }

    #[test]
    fn secure_http_plugin_enforces_tls_and_ssl_certificate_manager() {
        let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let wave = synth_wave();
        let wave_srv = wave.clone();

        let chain = vec![CertificateDer::from(TEST_LEAF_DER.to_vec())];
        let key = PrivateKeyDer::Pkcs8(TEST_LEAF_KEY_PKCS8_DER.to_vec().into());
        let mut srv_cfg = ServerConfig::builder_with_provider(net_tls::crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        srv_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let srv_cfg = Arc::new(srv_cfg);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((sock, peer)) = listener.accept() else {
                    break;
                };
                assert!(peer.ip().is_loopback());
                let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = sock.set_write_timeout(Some(Duration::from_secs(5)));
                let conn = ServerConnection::new(Arc::clone(&srv_cfg)).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, sock);
                let mut req = Vec::with_capacity(512);
                let mut buf = [0u8; 512];
                while req.len() < 2048 && !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                if req.is_empty() {
                    continue;
                }
                let req_text = String::from_utf8_lossy(&req);
                let first = req_text.lines().next().unwrap_or("");
                if first.starts_with("GET /downgrade ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:80/clip.wav\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = tls.write_all(resp.as_bytes());
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        wave_srv.len()
                    );
                    let _ = tls.write_all(hdr.as_bytes());
                    let _ = tls.write_all(&wave_srv);
                }
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });

        unsafe {
            let handler = receive_com(|out| {
                MFCreateSecureHttpSchemePlugin(&IID_IMF_SCHEME_HANDLER, out)
            })
            .unwrap();
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(test_cb_vtable(), tx).cast()).unwrap();

            // Plain http:// must be rejected by SecureHttpSchemePlugin.
            let plain = utf16_unaligned(&format!("http://127.0.0.1:{port}/clip.wav"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[plain.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                MF_E_UNSUPPORTED_SCHEME
            );

            let https_url = utf16_unaligned(&format!("https://127.0.0.1:{port}/clip.wav"));

            // 1. Default strict WebPKI verification rejects self-signed test cert.
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[https_url.as_ptr().add(1) as u64, MF_RESOLUTION_BYTESTREAM as u64, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_strict = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut kind = MF_OBJECT_INVALID;
            let mut obj = null_mut::<c_void>();
            let hr_strict = com_call_slot(
                handler.as_ptr(),
                4,
                res_strict.as_ptr() as u64,
                (&raw mut kind) as u64,
                (&raw mut obj) as u64,
            );
            assert_eq!(hr_strict, hresult_from_win32(ERROR_WINHTTP_SECURE_INVALID_CA));
            assert!(obj.is_null());

            // 1b. IMFSSLCertificateManager with *pfOverrideAutomaticCheck = FALSE keeps strict WebPKI.
            let no_override_mgr = ComObj::new(
                mock_ssl_mgr_vtable(),
                MockSslMgrState {
                    override_auto: 0,
                    accept_cert: true,
                    expected_der: TEST_LEAF_DER.to_vec(),
                    policy_called: AtomicBool::new(false),
                    cert_called: AtomicBool::new(false),
                    cert_matched: AtomicBool::new(false),
                },
            );
            let no_override_props = make_ssl_props(no_override_mgr.cast());
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[
                        https_url.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        no_override_props.as_ptr() as u64,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_no_ov = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let hr_no_ov = com_call_slot(
                handler.as_ptr(),
                4,
                res_no_ov.as_ptr() as u64,
                (&raw mut kind) as u64,
                (&raw mut obj) as u64,
            );
            assert_eq!(hr_no_ov, hresult_from_win32(ERROR_WINHTTP_SECURE_INVALID_CA));
            assert!(ComObj::inner(no_override_mgr)
                .policy_called
                .load(Ordering::Acquire));
            assert!(!ComObj::inner(no_override_mgr)
                .cert_called
                .load(Ordering::Acquire));
            drop(no_override_props);
            ComObj::release(no_override_mgr);

            // 2. IMFSSLCertificateManager rejecting cert via OnServerCertificate(*pfIsGood = FALSE).
            let rej_mgr = ComObj::new(
                mock_ssl_mgr_vtable(),
                MockSslMgrState {
                    override_auto: 1,
                    accept_cert: false,
                    expected_der: TEST_LEAF_DER.to_vec(),
                    policy_called: AtomicBool::new(false),
                    cert_called: AtomicBool::new(false),
                    cert_matched: AtomicBool::new(false),
                },
            );
            let rej_props = make_ssl_props(rej_mgr.cast());
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[
                        https_url.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        rej_props.as_ptr() as u64,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_rej = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let hr_rej = com_call_slot(
                handler.as_ptr(),
                4,
                res_rej.as_ptr() as u64,
                (&raw mut kind) as u64,
                (&raw mut obj) as u64,
            );
            assert_eq!(hr_rej, hresult_from_win32(ERROR_WINHTTP_SECURE_INVALID_CA));
            assert!(ComObj::inner(rej_mgr).policy_called.load(Ordering::Acquire));
            assert!(ComObj::inner(rej_mgr).cert_called.load(Ordering::Acquire));
            assert!(ComObj::inner(rej_mgr).cert_matched.load(Ordering::Acquire));
            drop(rej_props);
            ComObj::release(rej_mgr);

            // 3. IMFSSLCertificateManager verifying exact DER bytes -> succeeds & resolves IMFMediaSource.
            let ok_mgr = ComObj::new(
                mock_ssl_mgr_vtable(),
                MockSslMgrState {
                    override_auto: 1,
                    accept_cert: true,
                    expected_der: TEST_LEAF_DER.to_vec(),
                    policy_called: AtomicBool::new(false),
                    cert_called: AtomicBool::new(false),
                    cert_matched: AtomicBool::new(false),
                },
            );
            let ok_props = make_ssl_props(ok_mgr.cast());
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[
                        https_url.as_ptr().add(1) as u64,
                        MF_RESOLUTION_MEDIASOURCE as u64,
                        ok_props.as_ptr() as u64,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_ok = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let hr_ok = com_call_slot(
                handler.as_ptr(),
                4,
                res_ok.as_ptr() as u64,
                (&raw mut kind) as u64,
                (&raw mut obj) as u64,
            );
            assert_eq!(hr_ok, S_OK);
            assert_eq!(kind, MF_OBJECT_MEDIASOURCE);
            let src = ComPtr::from_raw(obj).unwrap();
            assert!(src.query_interface(&IID_IMFMediaSource).is_ok());
            assert!(ComObj::inner(ok_mgr).cert_matched.load(Ordering::Acquire));

            // 4. HTTPS -> HTTP downgrade redirect is rejected with NS_E_CONNECTION_FAILURE.
            let down_url = utf16_unaligned(&format!("https://127.0.0.1:{port}/downgrade"));
            assert_eq!(
                com_call_slot_raw(
                    handler.as_ptr(),
                    3,
                    &[
                        down_url.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        ok_props.as_ptr() as u64,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let res_down = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res_down.as_ptr() as u64,
                    (&raw mut kind) as u64,
                    (&raw mut obj) as u64,
                ),
                NS_E_CONNECTION_FAILURE
            );

            drop(ok_props);
            ComObj::release(ok_mgr);
        }
        let _ = server.join();
    }
}
