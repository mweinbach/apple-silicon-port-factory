//! Retail-verified local guest-VFS `MFCreateUrlmonSchemePlugin`
//! (`CLSID_UrlmonSchemePlugin` -> `IMFSchemeHandler`) implementation for
//! `mf.dll`.
//!
//! # Static factual ABI evidence
//! - Retail `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`, SHA-256
//!   `0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`,
//!   CodeView `mf.pdb` `443EB1E751D45045C08AE7BD1B4E39FB1`):
//!   - Export ord `#75` `MFCreateUrlmonSchemePlugin` (RVA `0x432a0`, `retl $0x8`):
//!     `HRESULT WINAPI MFCreateUrlmonSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
//!   - Disassembly (`0x100432a0..0x100432bb`): calls delay-loaded
//!     `api-ms-win-core-com-l1-1-0.dll!CoCreateInstance` (`0x10069094`) with
//!     `rclsid = &CLSID_UrlmonSchemePlugin` (`0x10017780` =
//!     `{9ec4b4f9-3029-45ad-947b-344de2a249e2}`), `pUnkOuter = NULL`,
//!     `dwClsContext = CLSCTX_INPROC_SERVER (1)`, `riid`, `ppvHandler`.
//! - Retail x64 `combase.dll` (SHA-256
//!   `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - `CoCreateInstance` (`0x180056fa0`): null `ppv` (`0x180056fd5..0x180057247`)
//!     returns `E_INVALIDARG` (`0x80070057`).
//! - Retail x64 `mfplat.dll` (SHA-256
//!   `5cf99258e449ed2ddc3df3c1cf802b645aac8a074cec440119054c2ff630e86b`):
//!   - Registers `CLSID_UrlmonSchemePlugin` (`{9ec4b4f9-3029-45ad-947b-344de2a249e2}`)
//!     in its built-in scheme plugin CLSID table (`0x1800db1cc`, `0x1800db2f8`).
//! - Windows SDK `mfidl.h` and Wine 12.0-rc2 `dlls/mf/scheme_handler.c`
//!   (Copyright 2022 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later):
//!   - `IMFSchemeHandler` (`IID {6d4c7b74-52a0-4bb7-b0db-55f29f47a668}`):
//!     6-slot Win64 COM vtable (`QueryInterface`, `AddRef`, `Release`,
//!     `BeginCreateObject`, `EndCreateObject`, `CancelObjectCreation`).
//!   - Opens the target URL read-only via `urlmon.dll!URLOpenBlockingStreamW`,
//!     wraps the resulting `IStream` via `mfplat.dll!MFCreateMFByteStreamOnStream`,
//!     deletes `MF_BYTESTREAM_ORIGIN_NAME`, sets `MF_BYTESTREAM_EFFECTIVE_URL`
//!     and `MF_BYTESTREAM_CONTENT_TYPE` (`"application/octet-stream"`), and
//!     when `MF_RESOLUTION_MEDIASOURCE` is set resolves an `IMFMediaSource`
//!     through `IMFSourceResolver::CreateObjectFromByteStream`.
//! - Security boundary: strictly local guest VFS `file:` URLs (including
//!   `file://localhost/<drive>:/...`). Remote schemes (`http:`, `https:`,
//!   `ftp:`, `rtsp:`, `mms:`, etc.), remote authorities, UNC paths, NT/Win32
//!   device namespaces, alternate data streams, embedded `%00`, and unmounted
//!   drives are rejected without any outside network access.
//!
//! # Parent wiring
//! In `crates/win32-rt/src/misc/mf.rs`:
//! - `mod url196;`
//! - `pub use url196::MFCreateUrlmonSchemePlugin;`
//! - `// @exports MFCreateUrlmonSchemePlugin`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, register_vtable_once, ComPtr, Guid,
    IID_IUnknown,
};
use crate::kernel32::file::guest_dos_target;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::{
    MF_E_OPERATION_CANCELLED, MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::async_extension;
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAttributes, IID_IMFAsyncCallback, MFASYNC_CALLBACK_QUEUE_IO,
    MFCreateAsyncResult, MFCreateMFByteStreamOnStream, MFCreatePathFromURL, MFInvokeCallback,
    MFPutWorkItem,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::urlmon::URLOpenBlockingStreamW;
use crate::types::{
    err, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};

use super::{receive_com, MFCreateSourceResolver};

// ============================================================================
// Constants, IIDs & Bounded Resource Limits
// ============================================================================

/// `IID_IMFSchemeHandler` (`mfidl.h`).
const IID_IMF_SCHEME_HANDLER: Guid = guid("6d4c7b74-52a0-4bb7-b0db-55f29f47a668");

/// `MF_BYTESTREAM_ORIGIN_NAME` (`mfobjects.idl`).
const MF_BYTESTREAM_ORIGIN_NAME: Guid = guid("fc358288-3cb6-460c-a424-b6681260375a");

/// `MF_BYTESTREAM_CONTENT_TYPE` (`mfobjects.idl`).
const MF_BYTESTREAM_CONTENT_TYPE: Guid = guid("fc358289-3cb6-460c-a424-b6681260375a");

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

// Async work item progress states.
const PHASE_REQUESTED: u8 = 0;
const PHASE_CANCELLED: u8 = 1;
const PHASE_COMPLETED: u8 = 2;

const MAX_URL_CHARS: usize = 32_768;
const MAX_PATH_CHARS: usize = 32_768;
const MAX_LIVE_PLUGINS: usize = 1024;
const MAX_LIVE_COOKIES: usize = 1024;
const MAX_LIVE_JOBS: usize = 1024;
const MAX_PENDING_ASYNC_OPS: usize = 256;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

// ============================================================================
// Private Allocation Identities & Guest-Isolated COM Object Registries
// ============================================================================

/// Guest-visible COM header: holds ONLY the vtable pointer.
/// All reference counts and Rust state remain strictly in private Rust memory.
#[repr(C)]
struct GuestComHeader {
    vtbl: *const usize,
}

struct PrivateComEntry<T> {
    header: Box<GuestComHeader>,
    expected_vtbl: usize,
    refs: u32,
    state: Arc<T>,
}

// SAFETY: `header` is a uniquely owned heap allocation whose vtable pointer
// targets an immutable `'static` vtable registered via `OnceLock`.
unsafe impl<T: Send + Sync> Send for PrivateComEntry<T> {}

struct PrivateComTable<T: Send + Sync> {
    max_entries: usize,
    entries: Mutex<HashMap<usize, PrivateComEntry<T>>>,
}

impl<T: Send + Sync> PrivateComTable<T> {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[inline]
    unsafe fn header_intact(entry: &PrivateComEntry<T>) -> bool {
        let ptr = (&*entry.header as *const GuestComHeader).cast::<usize>();
        readable_bytes(ptr.cast::<u8>(), std::mem::size_of::<usize>())
            && ptr.read_unaligned() == entry.expected_vtbl
    }

    fn alloc(&self, vtbl: *const usize, state: Arc<T>) -> Result<*mut c_void, HRESULT> {
        let header = Box::new(GuestComHeader { vtbl });
        let addr = (&*header as *const GuestComHeader) as usize;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= self.max_entries || map.try_reserve(1).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        map.insert(
            addr,
            PrivateComEntry {
                header,
                expected_vtbl: vtbl as usize,
                refs: 1,
                state,
            },
        );
        Ok(addr as *mut c_void)
    }

    fn contains(&self, addr: usize) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&addr)
    }

    fn overlaps_any(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let hdr_len = std::mem::size_of::<GuestComHeader>();
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| spans_overlap(addr, len, base, hdr_len))
    }

    /// Pin an `Arc<T>` for a live, untampered private COM allocation and drop
    /// the registry mutex before any I/O or guest reentry.
    unsafe fn pin(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&(this as usize))?;
        if entry.refs == 0 || !Self::header_intact(entry) {
            return None;
        }
        Some(Arc::clone(&entry.state))
    }

    unsafe fn add_ref(&self, this: *mut c_void) -> u32 {
        if this.is_null() {
            return 0;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    unsafe fn release(&self, this: *mut c_void) -> (u32, Option<Arc<T>>) {
        if this.is_null() {
            return (0, None);
        }
        let removed = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let addr = this as usize;
            let Some(entry) = map.get_mut(&addr) else {
                return (0, None);
            };
            if entry.refs == 0 || !Self::header_intact(entry) {
                return (0, None);
            }
            if entry.refs > 1 {
                entry.refs -= 1;
                return (entry.refs, None);
            }
            map.remove(&addr)
        };
        match removed {
            Some(PrivateComEntry { header, state, .. }) => {
                drop(header);
                (0, Some(state))
            }
            None => (0, None),
        }
    }

    fn revoke(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let removed = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        removed.map(|PrivateComEntry { header, state, .. }| {
            drop(header);
            state
        })
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
        supported_iid: Guid,
        null_ppv_hr: HRESULT,
    ) -> HRESULT {
        if ppv.is_null() {
            return null_ppv_hr;
        }
        if !writable_guest(ppv) {
            return E_POINTER;
        }
        // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        ppv.write_unaligned(null_mut());
        if this.is_null() {
            return E_INVALIDARG;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return E_INVALIDARG;
        }
        if iid == IID_IUnknown || iid == supported_iid {
            let Some(next) = entry.refs.checked_add(1) else {
                return E_OUTOFMEMORY;
            };
            if inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some() {
                return E_POINTER;
            }
            entry.refs = next;
            drop(map);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

static LIVE_URLMON_PLUGINS: LazyLock<PrivateComTable<UrlmonSchemeState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PLUGINS));
static LIVE_CANCEL_COOKIES: LazyLock<PrivateComTable<CancelCookieState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_COOKIES));
static LIVE_WORK_JOBS: LazyLock<PrivateComTable<WorkJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_JOBS));

// ============================================================================
// Checked Guest Memory, Callback Reentry Validation & Local VFS Path Guards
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
    LIVE_URLMON_PLUGINS.overlaps_any(addr, len)
        || LIVE_CANCEL_COOKIES.overlaps_any(addr, len)
        || LIVE_WORK_JOBS.overlaps_any(addr, len)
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
        _ => hresult_from_win32(code),
    })
}

unsafe fn is_own_non_callback_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_URLMON_PLUGINS.contains(addr)
        || LIVE_CANCEL_COOKIES.contains(addr)
        || LIVE_WORK_JOBS.contains(addr)
        || async_extension(obj).is_some()
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == urlmon_scheme_vtable() || vt == cancel_cookie_vtable() || vt == work_job_vtable() {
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

unsafe fn pin_native_async_result(p_result: *mut c_void) -> Option<ComPtr> {
    if p_result.is_null() || async_extension(p_result).is_none() {
        return None;
    }
    let pinned = ComPtr::retain(p_result)?;
    if async_extension(pinned.as_ptr()).is_none() {
        return None;
    }
    Some(pinned)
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

fn is_local_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'\\' | b'/')
}

fn has_disallowed_colon(path: &str) -> bool {
    let bytes = path.as_bytes();
    for (idx, &ch) in bytes.iter().enumerate() {
        if ch == b':' && !(idx == 1 && bytes[0].is_ascii_alphabetic()) {
            return true;
        }
    }
    false
}

fn is_remote_or_device_path(path: &str) -> bool {
    let normalized = path.replace('/', "\\");
    let lower = normalized.to_ascii_lowercase();
    normalized.starts_with(r"\\")
        || lower.starts_with(r"\??\")
        || lower.starts_with(r"\dosdevices\")
        || lower.starts_with(r"\device\")
        || crate::path::is_unc_path(&normalized)
        || crate::path::is_volume_guid_path(&normalized)
        || crate::path::device_name(&normalized).is_some()
        || has_disallowed_colon(&normalized)
}

fn enforce_guest_local_vfs_path(candidate: &str, remote_hr: HRESULT) -> Result<String, HRESULT> {
    if candidate.is_empty()
        || !is_local_drive_path(candidate)
        || is_remote_or_device_path(candidate)
    {
        return Err(remote_hr);
    }
    let abs = crate::path::absolute(candidate);
    let resolved = guest_dos_target(abs);
    if resolved.is_empty() || !is_local_drive_path(&resolved) || is_remote_or_device_path(&resolved)
    {
        return Err(remote_hr);
    }
    if crate::path::to_host(&resolved).is_none() {
        return Err(hresult_from_win32(err::ERROR_PATH_NOT_FOUND));
    }
    Ok(resolved)
}

fn encode_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn dos_path_to_canonical_file_url(dos_path: &str) -> String {
    let mut out = String::with_capacity(8 + dos_path.len());
    out.push_str("file:///");
    for ch in dos_path.chars() {
        match ch {
            '\\' => out.push('/'),
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            _ => out.push(ch),
        }
    }
    out
}

/// Validates that `url_raw` is a strictly local guest-VFS `file:` URL (no
/// outside network schemes, no remote/UNC authorities, no devices/ADS, no
/// unmounted drives) and returns `(canonical_file_url_z, effective_url_z)`.
unsafe fn resolve_local_urlmon_url(url_raw: *const u16) -> Result<(Vec<u16>, Vec<u16>), HRESULT> {
    let url = read_guest_wide(url_raw, MAX_URL_CHARS)?;
    if url.is_empty() {
        return Err(E_INVALIDARG);
    }
    if url.to_ascii_lowercase().contains("%00") {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }

    let is_file_scheme = url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"));
    if !is_file_scheme {
        let has_other_scheme = url
            .split(['/', '\\'])
            .next()
            .is_some_and(|head| head.len() > 2 && head.contains(':'));
        return Err(if has_other_scheme {
            MF_E_UNSUPPORTED_SCHEME
        } else {
            E_INVALIDARG
        });
    }

    let after = &url[5..];
    if let Some(rest) = after.strip_prefix("//").or_else(|| after.strip_prefix(r"\\")) {
        let starts_single_slash_drive = (rest.starts_with('/') || rest.starts_with('\\'))
            && rest
                .get(1..)
                .is_some_and(|tail| !tail.starts_with('/') && !tail.starts_with('\\'));
        let starts_localhost = rest.get(..10).is_some_and(|s| {
            s[..9].eq_ignore_ascii_case("localhost")
                && matches!(s.as_bytes()[9], b'/' | b'\\')
                && rest
                    .get(10..)
                    .is_some_and(|tail| !tail.starts_with('/') && !tail.starts_with('\\'))
        });
        let starts_drive = rest.len() >= 2
            && rest.as_bytes()[0].is_ascii_alphabetic()
            && rest.as_bytes()[1] == b':';
        if !starts_single_slash_drive && !starts_localhost && !starts_drive {
            return Err(MF_E_UNSUPPORTED_SCHEME);
        }
    }

    let effective_url_z = encode_wide_z(&url);
    let mut path_ptr: *mut u16 = null_mut();
    let hr = MFCreatePathFromURL(effective_url_z.as_ptr(), &mut path_ptr);
    if hr < 0 {
        return Err(hr);
    }
    if path_ptr.is_null() {
        return Err(E_UNEXPECTED);
    }
    let path_str = read_guest_wide(path_ptr, MAX_PATH_CHARS);
    CoTaskMemFree(path_ptr.cast());
    let path_str = path_str?;
    let resolved = enforce_guest_local_vfs_path(&path_str, MF_E_UNSUPPORTED_SCHEME)?;
    let canonical = dos_path_to_canonical_file_url(&resolved);
    Ok((encode_wide_z(&canonical), effective_url_z))
}

// ============================================================================
// UrlmonSchemePlugin State, Cancel Cookie, Async Work & Completion
// ============================================================================

struct UrlmonSchemeState {
    id: u64,
}

impl UrlmonSchemeState {
    fn new() -> Self {
        Self {
            id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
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
    progress: Arc<Progress>,
    canonical_url: Vec<u16>,
    effective_url: Vec<u16>,
    flags: u32,
    props: Option<GuestComRef>,
    callback: GuestComRef,
    state: Option<GuestComRef>,
    _permit: PendingAsyncPermit,
}

unsafe extern "win64" fn cancel_cookie_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_CANCEL_COOKIES.query_interface(this, riid, ppv, IID_IUnknown, E_POINTER)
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
    LIVE_WORK_JOBS.query_interface(this, riid, ppv, IID_IMFAsyncCallback, E_POINTER)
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

unsafe fn open_urlmon_target(job: &WorkJob) -> Result<ResolvedObject, HRESULT> {
    let mut istream_raw: *mut c_void = null_mut();
    let hr = URLOpenBlockingStreamW(
        null_mut(),
        job.canonical_url.as_ptr(),
        &mut istream_raw,
        0,
        null_mut(),
    );
    if hr < 0 {
        return Err(hr);
    }
    let Some(istream) = ComPtr::from_raw(istream_raw) else {
        return Err(E_UNEXPECTED);
    };

    let mut bs_raw: *mut c_void = null_mut();
    let hr = MFCreateMFByteStreamOnStream(istream.as_ptr(), &mut bs_raw);
    drop(istream);
    if hr < 0 {
        return Err(hr);
    }
    let Some(byte_stream) = ComPtr::from_raw(bs_raw) else {
        return Err(E_UNEXPECTED);
    };

    // Match Wine 12 `urlmon_stream_create`: clear `MF_BYTESTREAM_ORIGIN_NAME`,
    // set `MF_BYTESTREAM_EFFECTIVE_URL`, and set `MF_BYTESTREAM_CONTENT_TYPE`.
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
                job.effective_url.as_ptr() as u64,
                0,
            );
            let content_type = encode_wide_z("application/octet-stream");
            let _ = com_call_slot(
                attrs.as_ptr(),
                25, // IMFAttributes::SetString
                &MF_BYTESTREAM_CONTENT_TYPE as *const Guid as u64,
                content_type.as_ptr() as u64,
                0,
            );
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
            job.effective_url.as_ptr() as u64,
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
        open_urlmon_target(&job)
    };
    match job.progress.phase.swap(PHASE_COMPLETED, Ordering::AcqRel) {
        PHASE_CANCELLED => output = Err(MF_E_OPERATION_CANCELLED),
        PHASE_COMPLETED => return E_UNEXPECTED,
        _ => {}
    }

    // Re-validate guest callback and state vtables before creating/invoking result.
    if validate_async_callback(job.callback.as_ptr(), E_POINTER).is_err() {
        return E_POINTER;
    }
    let state_ptr = match &job.state {
        Some(st) => {
            if validate_unknown_slots(st.as_ptr()).is_err() {
                return E_POINTER;
            }
            st.as_ptr()
        }
        None => null_mut(),
    };

    let obj_ptr = output.as_ref().map_or(null_mut(), |o| o.object.as_ptr());
    let mut res_raw: *mut c_void = null_mut();
    let hr = MFCreateAsyncResult(obj_ptr, job.callback.as_ptr(), state_ptr, &mut res_raw);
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

unsafe extern "win64" fn urlmon_scheme_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_URLMON_PLUGINS.query_interface(this, riid, ppv, IID_IMF_SCHEME_HANDLER, E_INVALIDARG)
}

unsafe extern "win64" fn urlmon_scheme_add_ref(this: *mut c_void) -> u32 {
    LIVE_URLMON_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn urlmon_scheme_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_URLMON_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn urlmon_scheme_begin_create_object(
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
    let Some(plugin) = LIVE_URLMON_PLUGINS.pin(this) else {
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
    let (canonical_url, effective_url) = match resolve_local_urlmon_url(pwsz_url) {
        Ok(urls) => urls,
        Err(hr) => return hr,
    };
    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Retain guest COM references with post-reentry vtable validation.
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
            Ok(r) => r,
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

    // Revalidate guest cancel-cookie output AFTER all guest `AddRef` reentry.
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
        progress: Arc::clone(&progress),
        canonical_url,
        effective_url,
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

unsafe extern "win64" fn urlmon_scheme_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_URLMON_PLUGINS.pin(this) else {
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

    let Some(pinned_result) = pin_native_async_result(p_result) else {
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

unsafe extern "win64" fn urlmon_scheme_cancel_object_creation(
    this: *mut c_void,
    p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_URLMON_PLUGINS.pin(this) else {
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

fn urlmon_scheme_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            urlmon_scheme_qi as *const () as usize,
            urlmon_scheme_add_ref as *const () as usize,
            urlmon_scheme_release as *const () as usize,
            urlmon_scheme_begin_create_object as *const () as usize,
            urlmon_scheme_end_create_object as *const () as usize,
            urlmon_scheme_cancel_object_creation as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Export (`mf.dll`)
// ============================================================================

/// `STDAPI MFCreateUrlmonSchemePlugin(REFIID riid, LPVOID *ppvHandler);`
pub unsafe extern "win64" fn MFCreateUrlmonSchemePlugin(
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
    let raw = match LIVE_URLMON_PLUGINS
        .alloc(urlmon_scheme_vtable(), Arc::new(UrlmonSchemeState::new()))
    {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_handler, raw).is_err() {
        drop(LIVE_URLMON_PLUGINS.revoke(raw));
        return E_POINTER;
    }
    S_OK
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
    use std::ptr::null;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;

    static SERIAL: Mutex<()> = Mutex::new(());
    static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const FALSE: i32 = 0;

    const INET_E_RESOURCE_NOT_FOUND: HRESULT = 0x800C_0005u32 as HRESULT;
    const MFBYTESTREAM_IS_READABLE: u32 = 0x0000_0001;
    const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
    const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;

    struct GuardPages {
        pair: *mut u8,
        ro: *mut u8,
    }

    impl GuardPages {
        unsafe fn new() -> Self {
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old,
                ),
                FALSE
            );
            let ro = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!ro.is_null());
            std::ptr::write_bytes(ro, 0x5A, 64);
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                FALSE
            );
            Self { pair, ro }
        }

        unsafe fn noaccess(&self) -> *mut u8 {
            self.pair.add(PAGE_STRIDE)
        }

        unsafe fn straddle(&self, back: usize) -> *mut u8 {
            self.pair.add(PAGE_STRIDE - back)
        }
    }

    impl Drop for GuardPages {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.pair.cast(), 0, MEM_RELEASE);
                let _ = VirtualFree(self.ro.cast(), 0, MEM_RELEASE);
            }
        }
    }

    struct TempDirFixture {
        root: std::path::PathBuf,
        win_prefix: String,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl TempDirFixture {
        fn new(tag: &str) -> Self {
            let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
            let unique = format!("mf-url196-{tag}-{}-{seq}", std::process::id());
            let root = std::env::temp_dir().join(&unique);
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let win_prefix = format!("W:\\{unique}");
            let mount = crate::path::tests::scoped_mount_for_test(&win_prefix, &root);
            Self {
                root,
                win_prefix,
                _mount: mount,
            }
        }
    }

    impl Drop for TempDirFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn synth_wave() -> Vec<u8> {
        let mut bytes = b"RIFF\x36\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0".to_vec();
        bytes.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
        bytes.extend_from_slice(b"data\x08\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08");
        assert_eq!(bytes.len(), 62);
        bytes
    }

    fn utf16_odd(s: &str) -> Vec<u8> {
        let mut buf = vec![0xA5u8];
        for unit in s.encode_utf16().chain([0]) {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        buf.push(0xA5);
        buf
    }

    type SimpleCallback = ComObj<mpsc::Sender<ComPtr>>;

    unsafe extern "win64" fn simple_cb_qi(
        this: *mut SimpleCallback,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn simple_cb_params(
        _this: *mut SimpleCallback,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn simple_cb_invoke(
        this: *mut SimpleCallback,
        result: *mut c_void,
    ) -> HRESULT {
        let Some(res) = ComPtr::retain(result) else {
            return E_POINTER;
        };
        ComObj::inner(this)
            .send(res)
            .map_or(E_UNEXPECTED, |_| S_OK)
    }

    fn simple_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                simple_cb_qi as *const () as usize,
                com_add_ref::<mpsc::Sender<ComPtr>> as *const () as usize,
                com_release::<mpsc::Sender<ComPtr>> as *const () as usize,
                simple_cb_params as *const () as usize,
                simple_cb_invoke as *const () as usize,
            ]
        })
    }

    struct ReentrantSchemeState {
        handler: ComPtr,
        end_hr: Mutex<Option<HRESULT>>,
        obj_type: Mutex<Option<u32>>,
        is_media_source: AtomicBool,
        done: mpsc::Sender<()>,
    }

    unsafe extern "win64" fn reentrant_cb_qi(
        this: *mut ComObj<ReentrantSchemeState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn reentrant_cb_params(
        _this: *mut ComObj<ReentrantSchemeState>,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn reentrant_cb_invoke(
        this: *mut ComObj<ReentrantSchemeState>,
        result: *mut c_void,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        let mut kind = MF_OBJECT_INVALID;
        let mut obj: *mut c_void = null_mut();
        let hr = com_call_slot(
            st.handler.as_ptr(),
            4,
            result as u64,
            (&raw mut kind) as u64,
            (&raw mut obj) as u64,
        );
        if hr == S_OK && !obj.is_null() {
            let owned = ComPtr::from_raw(obj).unwrap();
            if let Ok(src) = owned.query_interface(&IID_IMFMediaSource) {
                st.is_media_source.store(true, Ordering::Release);
                let _ = com_call_slot(src.as_ptr(), 12, 0, 0, 0); // Shutdown
            }
        }
        *st.end_hr.lock().unwrap() = Some(hr);
        *st.obj_type.lock().unwrap() = Some(kind);
        let _ = st.done.send(());
        S_OK
    }

    fn reentrant_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                reentrant_cb_qi as *const () as usize,
                com_add_ref::<ReentrantSchemeState> as *const () as usize,
                com_release::<ReentrantSchemeState> as *const () as usize,
                reentrant_cb_params as *const () as usize,
                reentrant_cb_invoke as *const () as usize,
            ]
        })
    }

    enum HostileAction {
        CorruptSelfVtbl(*const usize),
        ProtectOutputReadOnly(*mut c_void),
        ReleaseOwner(*mut c_void),
    }

    unsafe impl Send for HostileAction {}
    unsafe impl Sync for HostileAction {}

    struct HostileCallbackState {
        action: Mutex<Option<HostileAction>>,
        saved_vtbl: *const usize,
        addref_calls: AtomicUsize,
        done: Option<mpsc::Sender<()>>,
    }

    unsafe impl Send for HostileCallbackState {}
    unsafe impl Sync for HostileCallbackState {}

    unsafe extern "win64" fn hostile_cb_qi(
        this: *mut ComObj<HostileCallbackState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn hostile_cb_add_ref(this: *mut ComObj<HostileCallbackState>) -> u32 {
        let st = ComObj::inner(this);
        let calls = st.addref_calls.fetch_add(1, Ordering::AcqRel);
        let r = com_add_ref(this);
        if calls == 0 {
            if let Some(action) = st.action.lock().unwrap().take() {
                match action {
                    HostileAction::CorruptSelfVtbl(bad_vtbl) => {
                        (*this).vtbl = bad_vtbl;
                    }
                    HostileAction::ProtectOutputReadOnly(page) => {
                        let mut old = 0u32;
                        let _ = VirtualProtect(page, PAGE_STRIDE, PAGE_READONLY, &mut old);
                    }
                    HostileAction::ReleaseOwner(owner) => {
                        com_call_release(owner);
                    }
                }
            }
        }
        r
    }

    unsafe extern "win64" fn hostile_cb_params(
        _this: *mut ComObj<HostileCallbackState>,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn hostile_cb_invoke(
        this: *mut ComObj<HostileCallbackState>,
        _result: *mut c_void,
    ) -> HRESULT {
        if let Some(tx) = &ComObj::inner(this).done {
            let _ = tx.send(());
        }
        S_OK
    }

    fn hostile_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                hostile_cb_qi as *const () as usize,
                hostile_cb_add_ref as *const () as usize,
                com_release::<HostileCallbackState> as *const () as usize,
                hostile_cb_params as *const () as usize,
                hostile_cb_invoke as *const () as usize,
            ]
        })
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct ForgedCom {
        vtbl: *const usize,
        refs: u32,
        pad: u32,
        bogus: usize,
    }

    #[test]
    fn urlmon_scheme_plugin_abi_guards_unaligned_and_vfs_bytestream() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("bytestream");
        let payload = b"URLMON-SCHEME-PLUGIN-196-LOCAL-VFS-PAYLOAD!!";
        std::fs::write(fx.root.join("sample notes.bin"), payload).unwrap();

        unsafe {
            let pages = GuardPages::new();

            // Exact retail MFCreateUrlmonSchemePlugin error codes + guard pages.
            assert_eq!(
                MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.noaccess().cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.straddle(4).cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.ro.cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateUrlmonSchemePlugin(
                    &IID_IMF_SCHEME_HANDLER,
                    (usize::MAX - 3) as *mut *mut c_void,
                ),
                E_POINTER
            );

            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(MFCreateUrlmonSchemePlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());
            out = 1usize as *mut c_void;
            assert_eq!(
                MFCreateUrlmonSchemePlugin(pages.noaccess().cast(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            out = 1usize as *mut c_void;
            assert_eq!(
                MFCreateUrlmonSchemePlugin(&IID_IMFAttributes, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Odd-aligned (+1 byte) IID and output pointer with sentinel bytes.
            let mut iid_raw = [0xCCu8; 18];
            iid_raw[1..17].copy_from_slice(&IID_IMF_SCHEME_HANDLER.to_bytes());
            let mut ptr_raw = [0xDDu8; 10];
            let ptr_out = ptr_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateUrlmonSchemePlugin(iid_raw.as_ptr().add(1).cast::<Guid>(), ptr_out),
                S_OK
            );
            assert_eq!((ptr_raw[0], ptr_raw[9]), (0xDD, 0xDD));
            let plugin = ComPtr::from_raw(ptr_out.read_unaligned()).unwrap();
            let other = receive_com(|p| MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                .unwrap();

            // QI identity and negative IID.
            let mut unk: *mut c_void = null_mut();
            assert_eq!(com_call_qi(plugin.as_ptr(), &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, plugin.as_ptr());
            com_call_release(unk);
            let mut bad: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_qi(plugin.as_ptr(), &IID_IMFAttributes, &mut bad),
                E_NOINTERFACE
            );
            assert!(bad.is_null());

            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();

            // Reject remote URLs, UNC escapes, devices, ADS, and non-drive Unix paths.
            for remote in [
                "http://example.invalid/a.bin",
                "https://example.invalid/a.bin",
                "ftp://example.invalid/a.bin",
                "rtsp://example.invalid/a.bin",
                "mms://example.invalid/a.bin",
                "file://remote.invalid/share/a.bin",
                "file:////server/share/a.bin",
                "file://localhost//server/share/a.bin",
                "file:///%5C%5Cserver%5Cshare%5Ca.bin",
                "file:///C:/dir/NUL",
                "file:///etc/passwd",
                "file:///C:/dir/a.bin:ads",
                "file:///C:/dir/a%00.bin",
            ] {
                let u = utf16_odd(remote);
                assert_eq!(
                    com_call_slot_raw(
                        plugin.as_ptr(),
                        3,
                        &[
                            u.as_ptr().add(1) as u64,
                            MF_RESOLUTION_BYTESTREAM as u64,
                            0,
                            0,
                            cb.as_ptr() as u64,
                            0,
                        ],
                    )
                    .unwrap() as HRESULT,
                    MF_E_UNSUPPORTED_SCHEME,
                    "failed to reject remote/device URL {remote:?}"
                );
            }

            // Reject unmounted drive outside guest local VFS.
            let unmounted = utf16_odd("file:///Q:/outside_vfs/a.bin");
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        unmounted.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );

            // Reject mutually exclusive flags, MF_RESOLUTION_WRITE, guard pages, and own object as callback.
            let url_str = format!(
                "file:///{}/sample%20notes.bin",
                fx.win_prefix.replace('\\', "/")
            );
            let mut url_buf = utf16_odd(&url_str);
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM) as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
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
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        pages.noaccess() as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        pages.ro as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        plugin.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );

            // Positive async open via urlmon -> IMFByteStream with odd-aligned URL + mutation + odd cookie.
            let mut cookie_raw = [0xEEu8; 10];
            let cookie_out = cookie_raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        cookie_out as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((cookie_raw[0], cookie_raw[9]), (0xEE, 0xEE));
            url_buf.fill(b'X');
            let cookie =
                ComPtr::from_raw(cookie_out.cast::<*mut c_void>().read_unaligned()).unwrap();

            let async_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();

            // Guard-page & overlapping outputs and cross-plugin calls must NOT consume result.
            let mut kind_tmp = MF_OBJECT_INVALID;
            let mut obj_tmp: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    pages.ro as u64,
                    (&raw mut obj_tmp) as u64,
                ),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind_tmp) as u64,
                    pages.straddle(4) as u64,
                ),
                E_POINTER
            );
            let mut overlap = [0u8; 16];
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    overlap.as_mut_ptr() as u64,
                    overlap.as_mut_ptr() as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    other.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind_tmp) as u64,
                    (&raw mut obj_tmp) as u64,
                ),
                MF_E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(other.as_ptr(), 5, cookie.as_ptr() as u64, 0, 0),
                MF_E_UNEXPECTED
            );
            assert_eq!(
                com_call_slot(plugin.as_ptr(), 5, cookie.as_ptr() as u64, 0, 0),
                MF_E_UNEXPECTED
            );

            // Genuine EndCreateObject with odd-aligned outputs.
            let mut kind_raw = [0x77u8; 6];
            let mut bs_raw = [0x88u8; 10];
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    kind_raw.as_mut_ptr().add(1) as u64,
                    bs_raw.as_mut_ptr().add(1) as u64,
                ),
                S_OK
            );
            assert_eq!((kind_raw[0], kind_raw[5]), (0x77, 0x77));
            assert_eq!((bs_raw[0], bs_raw[9]), (0x88, 0x88));
            assert_eq!(
                kind_raw.as_ptr().add(1).cast::<u32>().read_unaligned(),
                MF_OBJECT_BYTESTREAM
            );
            let bs = ComPtr::from_raw(bs_raw.as_ptr().add(1).cast::<*mut c_void>().read_unaligned())
                .unwrap();
            assert!(bs.query_interface(&IID_IMFByteStream).is_ok());

            // Double EndCreateObject must fail with MF_E_UNEXPECTED.
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind_tmp) as u64,
                    (&raw mut obj_tmp) as u64,
                ),
                MF_E_UNEXPECTED
            );

            // Verify read-only capabilities, length, payload bytes, and MF byte-stream attributes.
            let mut caps = 0u32;
            assert_eq!(com_call_slot(bs.as_ptr(), 3, (&raw mut caps) as u64, 0, 0), S_OK);
            assert_ne!(caps & MFBYTESTREAM_IS_READABLE, 0);
            assert_ne!(caps & MFBYTESTREAM_IS_SEEKABLE, 0);
            assert_eq!(caps & MFBYTESTREAM_IS_WRITABLE, 0);

            let mut len = 0u64;
            assert_eq!(com_call_slot(bs.as_ptr(), 4, (&raw mut len) as u64, 0, 0), S_OK);
            assert_eq!(len, payload.len() as u64);

            let mut got = vec![0u8; payload.len()];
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
            assert_eq!(read_n as usize, payload.len());
            assert_eq!(got.as_slice(), payload);

            let attrs = bs.query_interface(&IID_IMFAttributes).unwrap();
            let mut slen = 0u32;
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    11,
                    &MF_BYTESTREAM_ORIGIN_NAME as *const Guid as u64,
                    (&raw mut slen) as u64,
                    0,
                ),
                MF_E_ATTRIBUTENOTFOUND
            );
            let mut eff_buf = [0u16; 260];
            assert_eq!(
                com_call_slot_raw(
                    attrs.as_ptr(),
                    12,
                    &[
                        &MF_BYTESTREAM_EFFECTIVE_URL as *const Guid as u64,
                        eff_buf.as_mut_ptr() as u64,
                        eff_buf.len() as u64,
                        (&raw mut slen) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(String::from_utf16_lossy(&eff_buf[..slen as usize]), url_str);

            let mut ct_buf = [0u16; 64];
            assert_eq!(
                com_call_slot_raw(
                    attrs.as_ptr(),
                    12,
                    &[
                        &MF_BYTESTREAM_CONTENT_TYPE as *const Guid as u64,
                        ct_buf.as_mut_ptr() as u64,
                        ct_buf.len() as u64,
                        (&raw mut slen) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                String::from_utf16_lossy(&ct_buf[..slen as usize]),
                "application/octet-stream"
            );

            // Missing local VFS file completes asynchronously with INET_E_RESOURCE_NOT_FOUND.
            let missing_u = utf16_odd(&format!(
                "file:///{}/does_not_exist.bin",
                fx.win_prefix.replace('\\', "/")
            ));
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        missing_u.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let miss_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            kind_tmp = MF_OBJECT_BYTESTREAM;
            obj_tmp = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    miss_res.as_ptr() as u64,
                    (&raw mut kind_tmp) as u64,
                    (&raw mut obj_tmp) as u64,
                ),
                INET_E_RESOURCE_NOT_FOUND
            );
            assert_eq!(kind_tmp, MF_OBJECT_INVALID);
            assert!(obj_tmp.is_null());
        }
    }

    #[test]
    fn urlmon_scheme_plugin_resolves_media_source_reentrantly() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("media");
        std::fs::write(fx.root.join("clip.wav"), synth_wave()).unwrap();

        unsafe {
            let plugin = receive_com(|p| MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                .unwrap();

            // Null cookie returns E_POINTER; forged cookie returns MF_E_UNEXPECTED.
            assert_eq!(com_call_slot(plugin.as_ptr(), 5, 0, 0, 0), E_POINTER);
            let forged_cookie = ForgedCom {
                vtbl: cancel_cookie_vtable(),
                refs: 1,
                pad: 0,
                bogus: 0xDEAD_BEEF,
            };
            assert_eq!(
                com_call_slot(plugin.as_ptr(), 5, (&raw const forged_cookie) as u64, 0, 0),
                MF_E_UNEXPECTED
            );

            // Resolve file://localhost/<drive>:/.../clip.wav to IMFMediaSource
            // with reentrant EndCreateObject called inside Invoke.
            let (tx, rx) = mpsc::channel::<()>();
            let rstate = ReentrantSchemeState {
                handler: plugin.clone(),
                end_hr: Mutex::new(None),
                obj_type: Mutex::new(None),
                is_media_source: AtomicBool::new(false),
                done: tx,
            };
            let rcb_raw = ComObj::new(reentrant_cb_vtable(), rstate);
            let rcb = ComPtr::from_raw(rcb_raw.cast()).unwrap();

            let localhost_url = utf16_odd(&format!(
                "file://localhost/{}/clip.wav",
                fx.win_prefix.replace('\\', "/")
            ));
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        localhost_url.as_ptr().add(1) as u64,
                        MF_RESOLUTION_MEDIASOURCE as u64,
                        0,
                        0,
                        rcb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let inner = ComObj::inner(rcb_raw);
            assert_eq!(*inner.end_hr.lock().unwrap(), Some(S_OK));
            assert_eq!(*inner.obj_type.lock().unwrap(), Some(MF_OBJECT_MEDIASOURCE));
            assert!(inner.is_media_source.load(Ordering::Acquire));
        }
    }

    #[test]
    fn urlmon_scheme_plugin_rejects_forged_headers_and_hostile_callbacks() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("hostile");
        std::fs::write(fx.root.join("ok.bin"), b"HOSTILE-TEST").unwrap();
        let url_buf = utf16_odd(&format!(
            "file:///{}/ok.bin",
            fx.win_prefix.replace('\\', "/")
        ));

        unsafe {
            let pages = GuardPages::new();

            // 1. Forged UrlmonSchemePlugin header on stack must be rejected everywhere.
            let forged = ForgedCom {
                vtbl: urlmon_scheme_vtable(),
                refs: 1,
                pad: 0,
                bogus: 0x1234_5678,
            };
            let fptr = (&raw const forged) as *mut c_void;
            let mut fout: *mut c_void = 1usize as *mut c_void;
            let mut fkind = 0u32;
            assert_eq!(com_call_qi(fptr, &IID_IMF_SCHEME_HANDLER, &mut fout), E_INVALIDARG);
            assert!(fout.is_null());
            assert_eq!(com_call_slot(fptr, 1, 0, 0, 0), 0);
            assert_eq!(com_call_slot(fptr, 2, 0, 0, 0), 0);
            assert_eq!(
                com_call_slot_raw(
                    fptr,
                    3,
                    &[url_buf.as_ptr().add(1) as u64, 0, 0, 0, 0, 0],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(fptr, 4, 0, (&raw mut fkind) as u64, (&raw mut fout) as u64),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(fptr, 5, 1, 0, 0), E_INVALIDARG);

            // 2. Hostile callback #1: corrupts own vtable to NOACCESS during AddRef.
            let plugin = receive_com(|p| MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                .unwrap();
            let h1_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::CorruptSelfVtbl(
                        pages.noaccess().cast(),
                    ))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    done: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        h1_raw as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            (*h1_raw).vtbl = ComObj::inner(h1_raw).saved_vtbl;
            while com_call_release(h1_raw.cast()) > 0 {}

            // 3. Hostile callback #2: flips cookie output page to PAGE_READONLY during AddRef.
            let cookie_page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!cookie_page.is_null());
            let h2_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::ProtectOutputReadOnly(cookie_page))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    done: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        cookie_page as u64,
                        h2_raw as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            com_call_release(h2_raw.cast());
            let _ = VirtualFree(cookie_page, 0, MEM_RELEASE);

            // 4. Hostile callback #3: releases plugin's last external ref during AddRef.
            let doomed_raw = {
                let mut p: *mut c_void = null_mut();
                assert_eq!(MFCreateUrlmonSchemePlugin(&IID_IMF_SCHEME_HANDLER, &mut p), S_OK);
                p
            };
            let (tx3, rx3) = mpsc::channel::<()>();
            let h3_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::ReleaseOwner(doomed_raw))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    done: Some(tx3),
                },
            );
            assert_eq!(
                com_call_slot_raw(
                    doomed_raw,
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        MF_RESOLUTION_BYTESTREAM as u64,
                        0,
                        0,
                        h3_raw as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            rx3.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!LIVE_URLMON_PLUGINS.contains(doomed_raw as usize));
            com_call_release(h3_raw.cast());
        }
    }
}
