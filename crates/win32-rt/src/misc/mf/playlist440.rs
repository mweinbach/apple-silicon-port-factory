//! Verified guest-local playlist cache manager for `mf.dll!MFCreateCacheManager`.
//!
//! # Static factual ABI evidence
//! - Retail AMD64 Windows 10 `10.0.14393.0` (`mf.dll` RVA `0x3c640` delay-load
//!   thunk to `mfnetsrc.dll!MFCreateCacheManager` RVA `0x1e2b0`):
//!   `HRESULT WINAPI MFCreateCacheManager(LPCWSTR pszUrl, void **ppCacheManager);`
//! - `mfnetsrc.dll` `0x1e2b0`:
//!   1. Allocates `NET::CPlaylistFile` (`0x19f54` -> `0x05da0`), parses `pszUrl`
//!      via `CUri::Parse` (`0x05290` / `0x05160`), rejecting `file:` URLs and
//!      constructing the normalized WinINet cache key `mms://<host>/<path>`
//!      (omitting port, query, and fragment; `0x05f15..0x06056`).
//!   2. Calls `NET::CCacheLabel::OpenCacheFileLabel` (`0x06450` / `0x12af6..0x12cd6`),
//!      which queries `WININET.dll!GetUrlCacheEntryInfoW` for `lpszLocalFileName`
//!      (offset `0x10` in the `0x70`-byte `INTERNET_CACHE_ENTRY_INFOW`) and maps
//!      `ERROR_FILE_NOT_FOUND` (`0x80070002`) to `MF_E_NET_NOCACHE` (`0xC00D4271`).
//!   3. Opens the local cache file (`NET::CPlaylistFile::_OpenFile` `0x1e098`) and
//!      validates the 28-byte (`0x1c`) binary header (`0x12782..0x128bd`):
//!      - `[+0x00] u32 cbHeader` (`>= 0x1c`, even extra byte length)
//!      - `[+0x04] GUID {28ea9988-5f69-4e7f-9fee-3c81524abc00}` (`0x138ee8`)
//!      - `[+0x14] u32 dwFlags` (bit `0x10` marks playlist cache complete)
//!      - `[+0x18] u32 cEntries`
//!      - `[+0x1c .. cbHeader]` optional UTF-16LE scheme string
//!   4. Allocates `NET::CPlaylistManager` (`0x1a038` -> `0x1803c`) and calls
//!      `NET::CPlaylistManager::LoadCacheUrl` (`0x1bc3c`) ->
//!      `NET::CPlaylistFile::LoadEntries` (`0x1be74`), reading `cEntries`
//!      28-byte (`0x1c`) entry records (`[seq: u32, flags: u32, hash: [u8; 20]]`).
//!   5. Returns `S_OK` (`0`) when `cEntries <= 0x14` (20) and `IsPlaylistCacheComplete`
//!      (`0x19c20`: playlist header flag `0x10` set, an entry with `seq == 1` exists,
//!      and every entry from that entry through the end has flag `0x02` set).
//!      Otherwise returns `S_FALSE` (`1`) with the manager object populated from
//!      whatever state loaded cleanly (cache miss, malformed/truncated file,
//!      `cEntries > 20`, or incomplete flags).
//! - Primary manager COM vtable (`mfnetsrc.dll` `0x12c128`, 11 slots):
//!   - `[0] QueryInterface` (`0x1cd20`): `IID_IUnknown` (`this`) and
//!     `IID_IPropertyStore` (`this + 8`, vtable `0x12c0d0`).
//!   - `[1] AddRef` (`0x90a0`), `[2] Release` (`0x1cde0`).
//!   - `[3] GetCacheLocation(LPCWSTR *ppszLocation)` (`0x1b1b0`): writes borrowed
//!     `LPCWSTR` of the playlist WinINet cache file path (or `L""` when absent).
//!   - `[4] GetCacheEntryCount(DWORD *pcEntries)` (`0x90c0`): writes loaded entry count.
//!   - `[5] GetCacheEntryGuid(DWORD dwSeq, LPCWSTR *ppszGuid)` (`0x1ad50`): finds
//!     entry by `seq == dwSeq` (`0x1aac0`), runs `CPlaylistEntry::LoadCacheLabel`
//!     (`0x1b99c`) -> `MakeGuidName` (`0x1c104`: `L"mms://"` + 40 lowercase hex
//!     digits of the 20-byte entry hash) + WinINet `GetUrlCacheEntryInfoW`, and
//!     writes borrowed `LPCWSTR` of the entry cache URL (`E_INVALIDARG` on unknown
//!     seq, `MF_E_NET_NOCACHE` when absent from WinINet cache).
//!   - `[6] GetCacheEntryLocation(DWORD dwSeq, LPCWSTR *ppszLocation)` (`0x1ae90`):
//!     same lookup/load path, writing borrowed `LPCWSTR` of the entry's WinINet
//!     `lpszLocalFileName`.
//!   - `[7] DeleteCacheEntry(DWORD dwSeq)` (`0x1a1f0`): preserves `E_INVALIDARG`
//!     on invalid receiver or unknown seq and `E_FAIL` when the entry cache label
//!     is not loaded; rejects destructive cache deletion with `E_NOTIMPL`.
//!   - `[8] DeleteAllCacheEntries()` (`0x1a170`): validates receiver (`E_INVALIDARG`)
//!     and rejects destructive cache deletion with `E_NOTIMPL`.
//!   - `[9] DeletePlaylistCache()` (`0x1a230`): validates receiver (`E_INVALIDARG`)
//!     and rejects destructive cache deletion with `E_NOTIMPL`.
//!   - `[10] Shutdown()` (`0x1d6a0`): marks shut down and clears loaded entries,
//!     retaining previously issued borrowed views until manager release.
//! - Secondary `IPropertyStore` COM vtable (`mfnetsrc.dll` `0x12c0d0`, 8 slots):
//!   `QueryInterface`/`AddRef`/`Release` thunking to `this - 8`, `GetCount`
//!   (`0x1b0b0`, null -> `E_INVALIDARG`), `GetAt` (`0x1ac90`, out-of-range ->
//!   `0xC00D36BF`), `GetValue` (`0x1b500`, missing -> `0xC00D36BF`), `SetValue`
//!   (`0x1d560`), `Commit` (`0xa560` -> `S_OK`).
//! - Isolation & safety: strictly guest-only via `crate::misc::wininet::cache_snapshot`
//!   (verified process-local guest URL cache); zero network I/O, zero destructive
//!   cache deletion, embedded URL credentials rejected, no host COM,
//!   `PrivateComTable` (with cycle rejection), `OutputSpan`, `ProcessView`, and
//!   `misc::combase::interface::MethodWatch` identity guards with bounded work.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::MethodWatch;
use crate::misc::combase::malloc;
use crate::misc::ole32::{CoCreateGuid, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::wininet::cache_snapshot;
use crate::types::{
    err, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    LPCWSTR, S_FALSE, S_OK,
};

// ============================================================================
// Constants & Verified Binary Layout
// ============================================================================

const IID_IPROPERTYSTORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

/// Playlist cache header magic GUID (`mfnetsrc.dll` `0x138ee8`):
/// `{28ea9988-5f69-4e7f-9fee-3c81524abc00}`.
const PLAYLIST_HEADER_MAGIC: [u8; 16] = [
    0x88, 0x99, 0xea, 0x28, 0x69, 0x5f, 0x7f, 0x4e, 0x9f, 0xee, 0x3c, 0x81, 0x52, 0x4a, 0xbc, 0x00,
];

const PLAYLIST_HEADER_MIN_SIZE: usize = 0x1c;
const PLAYLIST_ENTRY_SIZE: usize = 0x1c;
const PLAYLIST_MAX_COMPLETE_ENTRIES: usize = 0x14; // 20 (`0x1bd81`)
const PLAYLIST_FLAG_COMPLETE: u32 = 0x10; // `0x19c42`

const ENTRY_FLAG_COMPLETE: u32 = 0x02; // `0x1b831`
const ENTRY_FLAG_NO_CACHE: u32 = 0x04; // `0x1ba14`
const ENTRY_FLAG_HAS_GUID: u32 = 0x08; // `0x1c169`

/// `MF_E_NET_NOCACHE` (`mfnetsrc.dll` `0x062c6`, `0x1bec3`, `0x1bc09`).
const MF_E_NET_NOCACHE: HRESULT = 0xC00D_4271u32 as HRESULT;
/// `MF_E_PROPERTY_NOT_FOUND` (`mfnetsrc.dll` `0x9130`, `0x93a98`, `0x93ad9`).
const MF_E_PROPERTY_NOT_FOUND: HRESULT = 0xC00D_36BFu32 as HRESULT;
/// `STG_E_INVALIDPARAMETER` returned for malformed/unsupported PROPVARIANTs.
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as HRESULT;

// Bounded resource limits.
const MAX_LIVE_MANAGERS: usize = 512;
const MAX_URL_CHARS: usize = 4096;
const MAX_HEADER_BYTES: usize = PLAYLIST_HEADER_MIN_SIZE + 256;
const MAX_LOAD_ENTRIES: usize = 64;
const MAX_PLAYLIST_BYTES: usize = MAX_HEADER_BYTES + MAX_LOAD_ENTRIES * PLAYLIST_ENTRY_SIZE;
const MAX_PROPERTIES: usize = 256;
const MAX_PROP_STRING_CHARS: usize = 8192;
const MAX_PROP_BLOB_BYTES: usize = 65_536;

// PROPVARIANT types.
const PROPVARIANT_SIZE: usize = 24;
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}
const _: () = assert!(size_of::<PropertyKey>() == 20);

const IFACE_COUNT: usize = 2;
const IFACE_MANAGER: usize = 0;
const IFACE_PROPSTORE: usize = 1;

// ============================================================================
// Validated Owned Guest COM Reference (MethodWatch-Guarded, No Lock on Drop)
// ============================================================================

struct SafeComRef {
    ptr: *mut c_void,
    watch: MethodWatch<2>,
}

unsafe impl Send for SafeComRef {}
unsafe impl Sync for SafeComRef {}

impl SafeComRef {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        // Reject retaining any live cache-manager interface to prevent reference cycles.
        if LIVE_MANAGERS.0.overlaps_any(ptr as usize, size_of::<usize>()) {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [1, 2])?;
        let add_ref_fn = watch.target(1)?;
        let _ = watch.target(2)?;
        if crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self { ptr, watch };
        let _ = guard.watch.target(2)?;
        Ok(guard)
    }
}

impl Drop for SafeComRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(rel_fn) = self.watch.target(2) {
                let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Temporarily holds a caller-bound `AddRef` guarded by the retained object's
/// `MethodWatch` until publication into caller memory succeeds.
struct TempGuestRef {
    base: Arc<SafeComRef>,
    transferred: bool,
}

impl TempGuestRef {
    unsafe fn acquire(base: Arc<SafeComRef>) -> Result<Self, HRESULT> {
        let add_ref_fn = base.watch.target(1)?;
        let _ = base.watch.target(2)?;
        if crate::call_guest8(add_ref_fn, base.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_INVALIDARG);
        }
        let guard = Self {
            base,
            transferred: false,
        };
        let _ = guard.base.watch.target(2)?;
        Ok(guard)
    }

    fn transfer(mut self) {
        self.transferred = true;
    }
}

impl Drop for TempGuestRef {
    fn drop(&mut self) {
        if !self.transferred {
            unsafe {
                if let Ok(rel_fn) = self.base.watch.target(2) {
                    let _ = crate::call_guest8(rel_fn, self.base.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

// ============================================================================
// Private Multi-Interface COM Table & Checked Memory Helpers
// ============================================================================

struct ManagerComTable(PrivateComTable<CacheManagerState, IFACE_COUNT>);

static LIVE_MANAGERS: LazyLock<ManagerComTable> =
    LazyLock::new(|| ManagerComTable(PrivateComTable::new(MAX_LIVE_MANAGERS)));

impl ManagerComTable {
    fn base(this: *mut c_void, slot: usize) -> Option<*mut c_void> {
        let off = slot.checked_mul(size_of::<usize>())?;
        let base = (this as usize).checked_sub(off)?;
        (base != 0).then_some(base as *mut c_void)
    }

    unsafe fn pin(
        &self,
        this: *mut c_void,
        slot: usize,
    ) -> Option<(*mut c_void, Arc<CacheManagerState>)> {
        let base = Self::base(this, slot)?;
        Some((base, self.0.pin(base)?))
    }

    unsafe fn add_ref(&self, this: *mut c_void, slot: usize) -> u32 {
        let Some(base) = Self::base(this, slot) else {
            return 0;
        };
        self.0.add_ref(base)
    }

    unsafe fn release(
        &self,
        this: *mut c_void,
        slot: usize,
    ) -> (u32, Option<Arc<CacheManagerState>>) {
        let Some(base) = Self::base(this, slot) else {
            return (0, None);
        };
        self.0.release(base)
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        iface_slot: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let Some(out_span) = capture_out_span(ppv) else {
            return E_POINTER;
        };
        // Snapshot `riid` before zeroing `*ppv` so aliasing `riid == ppv` is safe.
        let iid = match read_guest_unaligned(riid) {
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
        let target_slot = if iid == IID_IUnknown {
            Some(IFACE_MANAGER)
        } else if iid == IID_IPROPERTYSTORE {
            Some(IFACE_PROPSTORE)
        } else {
            None
        };
        let Some(slot) = target_slot else {
            return E_NOINTERFACE;
        };
        if self.0.add_ref_pinned(base, &state) == 0 {
            return E_INVALIDARG;
        }
        let iface_ptr = base.cast::<usize>().add(slot).cast::<c_void>();
        if !out_span.publish(None, || ppv.write_unaligned(iface_ptr)) {
            self.0.release_pinned(base, &state);
            return E_POINTER;
        }
        S_OK
    }
}

fn writable_guest_span(addr: usize, len: usize) -> bool {
    addr != 0
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !LIVE_MANAGERS.0.overlaps_any(addr, len)
        && !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

unsafe fn capture_out_span<T>(ptr: *mut T) -> Option<OutputSpan> {
    if ptr.is_null() {
        return None;
    }
    OutputSpan::capture(ptr as usize, size_of::<T>(), writable_guest_span)
}

unsafe fn capture_out_bytes(ptr: *mut u8, len: usize) -> Option<OutputSpan> {
    if ptr.is_null() || len == 0 {
        return None;
    }
    OutputSpan::capture(ptr as usize, len, writable_guest_span)
}

#[inline]
unsafe fn read_guest_unaligned<T>(ptr: *const T) -> Result<T, HRESULT> {
    let addr = ptr as usize;
    let len = size_of::<T>();
    if ptr.is_null()
        || addr.checked_add(len).is_none()
        || inaccessible(addr, len, false).is_some()
        || malloc::extent(ptr as *mut c_void).is_some_and(|size| size < len)
    {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
fn readable_bytes(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    addr != 0
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, false).is_none()
        && !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as HRESULT
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

fn alloc_wide_view(text: &str) -> Result<ProcessView, HRESULT> {
    let units: Vec<u16> = text.encode_utf16().collect();
    ProcessView::wide(&units).ok_or(E_OUTOFMEMORY)
}

// ============================================================================
// URL Normalization (`CUri::Parse` `0x05290` + `CPlaylistFile::Init` `0x05f15`)
// ============================================================================

fn parse_and_normalize_url(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty() || raw.len() > MAX_URL_CHARS {
        return Err(E_INVALIDARG);
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(E_INVALIDARG);
    }
    let Some(colon) = raw.find(':') else {
        return Err(E_INVALIDARG);
    };
    let scheme = &raw[..colon];
    if scheme.len() < 2 {
        return Err(E_INVALIDARG);
    }
    let mut scheme_chars = scheme.bytes();
    let first = scheme_chars.next().unwrap_or(0);
    if !first.is_ascii_alphabetic() {
        return Err(E_INVALIDARG);
    }
    if !scheme_chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return Err(E_INVALIDARG);
    }
    if scheme.eq_ignore_ascii_case("file") {
        return Err(E_INVALIDARG);
    }

    let scheme_lower = scheme.to_ascii_lowercase();
    let max_slashes = match scheme_lower.as_str() {
        "http" | "https" | "httpt" | "httpu" | "rtsp" | "rtspt" | "rtspu" | "mcast" | "mms"
        | "mmst" | "mmsu" | "httpd" | "ms-winsoundevent" | "ftp" => 2,
        _ => 3,
    };

    let after_colon = &raw[colon + 1..];
    let mut slash_count = 0usize;
    let mut rest = after_colon;
    while let Some(next) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('\\')) {
        slash_count += 1;
        rest = next;
    }
    if slash_count == 0 || slash_count > max_slashes {
        return Err(E_INVALIDARG);
    }

    // Authority runs until '/', '\\', '?', or '#'. Reject embedded credentials (`@`).
    let mut authority_end = rest.len();
    let mut in_bracket = false;
    let mut colon_pos: Option<usize> = None;
    for (idx, b) in rest.bytes().enumerate() {
        if in_bracket {
            if b == b'[' {
                return Err(E_INVALIDARG);
            }
            if b == b']' {
                in_bracket = false;
            }
            continue;
        }
        match b {
            b'[' => {
                if idx != 0 {
                    return Err(E_INVALIDARG);
                }
                in_bracket = true;
            }
            b'@' => return Err(E_INVALIDARG), // Disallow embedded credentials.
            b':' => {
                if colon_pos.is_some() {
                    return Err(E_INVALIDARG);
                }
                colon_pos = Some(idx);
            }
            b'/' | b'\\' | b'?' | b'#' => {
                authority_end = idx;
                break;
            }
            _ => {}
        }
    }
    if in_bracket {
        return Err(E_INVALIDARG);
    }
    let authority = &rest[..authority_end];
    let host = if let Some(cpos) = colon_pos {
        let port = &authority[cpos + 1..];
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(E_INVALIDARG);
        }
        if port.parse::<u16>().is_err() {
            return Err(E_INVALIDARG);
        }
        &authority[..cpos]
    } else {
        authority
    };
    if host.is_empty() {
        return Err(E_INVALIDARG);
    }

    // Retail `CUri::_Parse` (`0x05224..0x05231`) consumes one leading '/' or '\\',
    // then `CUri::Parse` (`0x05620`) stops the path at '?' or '#'.
    let after_auth = &rest[authority_end..];
    let path = if let Some(stripped) = after_auth
        .strip_prefix('/')
        .or_else(|| after_auth.strip_prefix('\\'))
    {
        let end = stripped.find(['?', '#']).unwrap_or(stripped.len());
        &stripped[..end]
    } else {
        ""
    };

    Ok(format!("mms://{host}/{path}"))
}

fn format_entry_guid_url(hash: &[u8; 20]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(6 + 40);
    out.push_str("mms://");
    for &b in hash {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// ============================================================================
// Verified Playlist Binary Parser (`mfnetsrc.dll` `0x12782..0x128bd` + `0x1be74`)
// ============================================================================

struct ParsedEntry {
    seq: u32,
    flags: u32,
    hash: [u8; 20],
}

struct ParsedPlaylist {
    flags: u32,
    entries: Vec<ParsedEntry>,
}

/// Verify and parse a `NET::CPlaylistFile` binary snapshot returned by
/// `crate::misc::wininet::cache_snapshot`.
fn parse_playlist_bytes(bytes: &[u8]) -> Option<ParsedPlaylist> {
    if bytes.len() < PLAYLIST_HEADER_MIN_SIZE {
        return None;
    }
    let cb_header = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    if !(PLAYLIST_HEADER_MIN_SIZE..=MAX_HEADER_BYTES).contains(&cb_header) {
        return None;
    }
    if bytes[4..20] != PLAYLIST_HEADER_MAGIC {
        return None;
    }
    let flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    let entry_count = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;

    let extra_bytes = cb_header - PLAYLIST_HEADER_MIN_SIZE;
    if extra_bytes & 1 != 0 || bytes.len() < cb_header {
        return None;
    }
    if entry_count > MAX_LOAD_ENTRIES {
        return None;
    }
    let entries_bytes = entry_count.checked_mul(PLAYLIST_ENTRY_SIZE)?;
    let entries_end = cb_header.checked_add(entries_bytes)?;
    if bytes.len() < entries_end {
        return None;
    }

    let mut entries = Vec::with_capacity(entry_count);
    for rec in bytes[cb_header..entries_end].chunks_exact(PLAYLIST_ENTRY_SIZE) {
        let seq = u32::from_le_bytes(rec[0..4].try_into().ok()?);
        let entry_flags = u32::from_le_bytes(rec[4..8].try_into().ok()?);
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&rec[8..28]);
        entries.push(ParsedEntry {
            seq,
            flags: entry_flags,
            hash,
        });
    }

    Some(ParsedPlaylist { flags, entries })
}

/// Retail `IsPlaylistCacheComplete` (`mfnetsrc.dll` `0x19c20`).
fn is_playlist_cache_complete(playlist: &ParsedPlaylist) -> bool {
    if playlist.flags & PLAYLIST_FLAG_COMPLETE == 0 {
        return false;
    }
    let Some(first_idx) = playlist.entries.iter().position(|e| e.seq == 1) else {
        return false;
    };
    playlist.entries[first_idx..]
        .iter()
        .all(|e| e.flags & ENTRY_FLAG_COMPLETE != 0)
}

// ============================================================================
// Owned PROPVARIANT Storage (Callback-Safe, Unaligned-Safe)
// ============================================================================

enum OwnedPropValue {
    Inline([u8; PROPVARIANT_SIZE]),
    LpStr(Option<Vec<u8>>),
    LpWStr(Option<Vec<u16>>),
    Clsid(Guid),
    Blob(Vec<u8>),
    Com { vt: u16, obj: Option<Arc<SafeComRef>> },
}

impl OwnedPropValue {
    /// Snapshot and validate a guest `PROPVARIANT` outside any lock.
    unsafe fn from_guest(pv: *const u8) -> Result<Self, HRESULT> {
        let addr = pv as usize;
        if pv.is_null()
            || addr.checked_add(PROPVARIANT_SIZE).is_none()
            || inaccessible(addr, PROPVARIANT_SIZE, false).is_some()
            || malloc::extent(pv as *mut c_void).is_some_and(|size| size < PROPVARIANT_SIZE)
        {
            return Err(E_POINTER);
        }
        let mut raw = [0u8; PROPVARIANT_SIZE];
        copy_nonoverlapping(pv, raw.as_mut_ptr(), PROPVARIANT_SIZE);
        let vt = u16::from_le_bytes([raw[0], raw[1]]);
        match vt {
            VT_EMPTY | VT_NULL => {
                let mut clean = [0u8; PROPVARIANT_SIZE];
                clean[0..2].copy_from_slice(&vt.to_le_bytes());
                Ok(Self::Inline(clean))
            }
            VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR | VT_BOOL | VT_I1
            | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT | VT_UINT | VT_FILETIME => {
                raw[2..8].fill(0);
                raw[16..24].fill(0);
                Ok(Self::Inline(raw))
            }
            VT_DECIMAL => {
                raw[16..24].fill(0);
                Ok(Self::Inline(raw))
            }
            VT_LPSTR => {
                let ptr = usize::from_le_bytes(raw[8..16].try_into().unwrap());
                if ptr == 0 {
                    Ok(Self::LpStr(None))
                } else {
                    let bytes = read_terminated_bytes::<1>(ptr, MAX_PROP_STRING_CHARS)
                        .map_err(|code| {
                            if code == err::ERROR_INSUFFICIENT_BUFFER {
                                E_INVALIDARG
                            } else {
                                E_POINTER
                            }
                        })?;
                    Ok(Self::LpStr(Some(bytes)))
                }
            }
            VT_LPWSTR => {
                let ptr = usize::from_le_bytes(raw[8..16].try_into().unwrap());
                if ptr == 0 {
                    Ok(Self::LpWStr(None))
                } else {
                    let bytes = read_terminated_bytes::<2>(ptr, MAX_PROP_STRING_CHARS)
                        .map_err(|code| {
                            if code == err::ERROR_INSUFFICIENT_BUFFER {
                                E_INVALIDARG
                            } else {
                                E_POINTER
                            }
                        })?;
                    let units = bytes
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    Ok(Self::LpWStr(Some(units)))
                }
            }
            VT_CLSID => {
                let ptr = usize::from_le_bytes(raw[8..16].try_into().unwrap()) as *const Guid;
                if ptr.is_null() {
                    return Err(STG_E_INVALIDPARAMETER);
                }
                let g = read_guest_unaligned(ptr)?;
                Ok(Self::Clsid(g))
            }
            VT_BLOB => {
                let cb = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
                let data_ptr = usize::from_le_bytes(raw[16..24].try_into().unwrap());
                if cb > MAX_PROP_BLOB_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                if cb == 0 {
                    Ok(Self::Blob(Vec::new()))
                } else if data_ptr == 0 {
                    Err(STG_E_INVALIDPARAMETER)
                } else if !readable_bytes(data_ptr, cb) {
                    Err(E_POINTER)
                } else {
                    let mut out = vec![0u8; cb];
                    copy_nonoverlapping(data_ptr as *const u8, out.as_mut_ptr(), cb);
                    Ok(Self::Blob(out))
                }
            }
            VT_UNKNOWN | VT_DISPATCH => {
                let ptr = usize::from_le_bytes(raw[8..16].try_into().unwrap()) as *mut c_void;
                let obj = if ptr.is_null() {
                    None
                } else {
                    Some(Arc::new(SafeComRef::retain(ptr)?))
                };
                Ok(Self::Com { vt, obj })
            }
            _ => Err(STG_E_INVALIDPARAMETER),
        }
    }

    /// Snapshot fields under the lock, cloning any retained `Arc<SafeComRef>`
    /// so its `MethodWatch` and guest COM lifetime remain pinned outside the lock.
    fn snapshot(&self) -> PropSnapshot {
        match self {
            Self::Inline(raw) => PropSnapshot::Inline(*raw),
            Self::LpStr(s) => PropSnapshot::LpStr(s.clone()),
            Self::LpWStr(w) => PropSnapshot::LpWStr(w.clone()),
            Self::Clsid(g) => PropSnapshot::Clsid(*g),
            Self::Blob(b) => PropSnapshot::Blob(b.clone()),
            Self::Com { vt, obj } => PropSnapshot::Com {
                vt: *vt,
                obj: obj.as_ref().map(Arc::clone),
            },
        }
    }
}

enum PropSnapshot {
    Inline([u8; PROPVARIANT_SIZE]),
    LpStr(Option<Vec<u8>>),
    LpWStr(Option<Vec<u16>>),
    Clsid(Guid),
    Blob(Vec<u8>),
    Com { vt: u16, obj: Option<Arc<SafeComRef>> },
}

impl PropSnapshot {
    /// Materialize into `dst` through a captured `OutputSpan`, rolling back any
    /// allocated memory or added COM reference if publication fails.
    unsafe fn publish_to(self, dst: *mut u8, span: &OutputSpan) -> HRESULT {
        match self {
            Self::Inline(raw) => {
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    S_OK
                } else {
                    E_POINTER
                }
            }
            Self::LpStr(opt) => {
                let mut raw = [0u8; PROPVARIANT_SIZE];
                raw[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
                let alloc_ptr = if let Some(bytes) = opt {
                    let Some(need) = bytes.len().checked_add(1) else {
                        return E_OUTOFMEMORY;
                    };
                    let mem = CoTaskMemAlloc(need) as *mut u8;
                    if mem.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    if !writable_guest_span(mem as usize, need) {
                        return E_POINTER;
                    }
                    if !bytes.is_empty() {
                        copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
                    }
                    mem.add(bytes.len()).write(0);
                    mem
                } else {
                    null_mut()
                };
                raw[8..16].copy_from_slice(&(alloc_ptr as usize).to_le_bytes());
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    S_OK
                } else {
                    if !alloc_ptr.is_null() {
                        CoTaskMemFree(alloc_ptr.cast());
                    }
                    E_POINTER
                }
            }
            Self::LpWStr(opt) => {
                let mut raw = [0u8; PROPVARIANT_SIZE];
                raw[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                let alloc_ptr = if let Some(units) = opt {
                    let Some(need) = units.len().checked_add(1).and_then(|n| n.checked_mul(2))
                    else {
                        return E_OUTOFMEMORY;
                    };
                    let mem = CoTaskMemAlloc(need) as *mut u16;
                    if mem.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    if !writable_guest_span(mem as usize, need) {
                        return E_POINTER;
                    }
                    for (i, &u) in units.iter().enumerate() {
                        mem.add(i).write_unaligned(u);
                    }
                    mem.add(units.len()).write_unaligned(0);
                    mem
                } else {
                    null_mut()
                };
                raw[8..16].copy_from_slice(&(alloc_ptr as usize).to_le_bytes());
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    S_OK
                } else {
                    if !alloc_ptr.is_null() {
                        CoTaskMemFree(alloc_ptr.cast());
                    }
                    E_POINTER
                }
            }
            Self::Clsid(g) => {
                let mem = CoTaskMemAlloc(size_of::<Guid>()) as *mut Guid;
                if mem.is_null() {
                    return E_OUTOFMEMORY;
                }
                if !writable_guest_span(mem as usize, size_of::<Guid>()) {
                    return E_POINTER;
                }
                mem.write_unaligned(g);
                let mut raw = [0u8; PROPVARIANT_SIZE];
                raw[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
                raw[8..16].copy_from_slice(&(mem as usize).to_le_bytes());
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    S_OK
                } else {
                    CoTaskMemFree(mem.cast());
                    E_POINTER
                }
            }
            Self::Blob(bytes) => {
                let mut raw = [0u8; PROPVARIANT_SIZE];
                raw[0..2].copy_from_slice(&VT_BLOB.to_le_bytes());
                raw[8..12].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
                let alloc_ptr = if bytes.is_empty() {
                    null_mut()
                } else {
                    let mem = CoTaskMemAlloc(bytes.len()) as *mut u8;
                    if mem.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    if !writable_guest_span(mem as usize, bytes.len()) {
                        return E_POINTER;
                    }
                    copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
                    mem
                };
                raw[16..24].copy_from_slice(&(alloc_ptr as usize).to_le_bytes());
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    S_OK
                } else {
                    if !alloc_ptr.is_null() {
                        CoTaskMemFree(alloc_ptr.cast());
                    }
                    E_POINTER
                }
            }
            Self::Com { vt, obj } => {
                let (ptr, retained) = match obj {
                    None => (null_mut(), None),
                    Some(base) => {
                        let ptr = base.as_ptr();
                        match TempGuestRef::acquire(base) {
                            Ok(r) => (ptr, Some(r)),
                            Err(hr) => return hr,
                        }
                    }
                };
                let mut raw = [0u8; PROPVARIANT_SIZE];
                raw[0..2].copy_from_slice(&vt.to_le_bytes());
                raw[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
                if span.publish(None, || copy_nonoverlapping(raw.as_ptr(), dst, PROPVARIANT_SIZE)) {
                    if let Some(r) = retained {
                        r.transfer();
                    }
                    S_OK
                } else {
                    // `retained` drops here and releases the extra caller ref via MethodWatch.
                    E_POINTER
                }
            }
        }
    }
}

// ============================================================================
// Cache Manager Runtime State
// ============================================================================

struct PlaylistEntryState {
    seq: u32,
    flags: u32,
    hash: [u8; 20],
    guid_name: Option<String>,
    guid_view: Option<ProcessView>,
    label_loaded: bool,
    location_view: Option<ProcessView>,
}

struct PropertyEntry {
    key: PropertyKey,
    value: OwnedPropValue,
}

struct ManagerRuntime {
    shutdown: bool,
    playlist_location_view: Option<ProcessView>,
    empty_view: ProcessView,
    retired_views: Vec<ProcessView>,
    entries: Vec<PlaylistEntryState>,
    properties: Vec<PropertyEntry>,
}

struct CacheManagerState {
    runtime: Mutex<ManagerRuntime>,
}

impl Drop for CacheManagerState {
    fn drop(&mut self) {
        // Drain properties before dropping so any COM Release callbacks run
        // without holding `self.runtime`.
        let props = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut rt.properties)
        };
        drop(props);
    }
}

/// Resolve an entry's WinINet cache label (`NET::CPlaylistEntry::LoadCacheLabel`
/// `0x1b99c` + `MakeGuidName` `0x1c104`), releasing the manager lock around
/// verified WinINet metadata lookup and `ProcessView` allocation, then revalidating state.
unsafe fn ensure_entry_label(
    state: &CacheManagerState,
    dw_seq: u32,
) -> Result<(*const u16, *const u16), HRESULT> {
    let guid_url = {
        let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let empty_ptr = rt.empty_view.as_ptr();
        let Some(entry) = rt.entries.iter_mut().find(|e| e.seq == dw_seq) else {
            return Err(E_INVALIDARG);
        };
        if entry.label_loaded {
            let guid_ptr = entry
                .guid_view
                .as_ref()
                .map_or(empty_ptr, ProcessView::as_ptr)
                .cast::<u16>();
            let loc_ptr = entry
                .location_view
                .as_ref()
                .map_or(empty_ptr, ProcessView::as_ptr)
                .cast::<u16>();
            return Ok((guid_ptr, loc_ptr));
        }
        if entry.flags & ENTRY_FLAG_NO_CACHE != 0 {
            return Err(MF_E_NET_NOCACHE);
        }
        if let Some(existing) = entry.guid_name.clone() {
            existing
        } else {
            if entry.flags & ENTRY_FLAG_HAS_GUID == 0 {
                let mut g = [0u8; 16];
                let hr = CoCreateGuid(g.as_mut_ptr());
                if hr < 0 {
                    return Err(hr);
                }
                entry.hash[..16].copy_from_slice(&g);
                entry.hash[16..].fill(0);
                entry.flags |= ENTRY_FLAG_HAS_GUID;
            }
            let name = format_entry_guid_url(&entry.hash);
            entry.guid_name = Some(name.clone());
            name
        }
    };

    // Perform verified WinINet metadata lookup (max = 0) and ProcessView allocation outside the lock.
    let local_path = match cache_snapshot(&guid_url, 0) {
        Ok((p, _)) if !p.is_empty() => p,
        Ok(_) | Err(err::ERROR_FILE_NOT_FOUND) => {
            let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = rt.entries.iter_mut().find(|e| e.seq == dw_seq) {
                entry.flags |= ENTRY_FLAG_NO_CACHE;
            }
            return Err(MF_E_NET_NOCACHE);
        }
        Err(code) => return Err(hresult_from_win32(code)),
    };
    let guid_view = alloc_wide_view(&guid_url)?;
    let loc_view = alloc_wide_view(&local_path)?;

    // Revalidate entry under the lock after releasing it for WinINet lookup.
    let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let empty_ptr = rt.empty_view.as_ptr();
    let Some(entry) = rt.entries.iter_mut().find(|e| e.seq == dw_seq) else {
        return Err(E_INVALIDARG);
    };
    if entry.label_loaded {
        let guid_ptr = entry
            .guid_view
            .as_ref()
            .map_or(empty_ptr, ProcessView::as_ptr)
            .cast::<u16>();
        let loc_ptr = entry
            .location_view
            .as_ref()
            .map_or(empty_ptr, ProcessView::as_ptr)
            .cast::<u16>();
        return Ok((guid_ptr, loc_ptr));
    }
    let guid_ptr = guid_view.as_ptr().cast::<u16>();
    let loc_ptr = loc_view.as_ptr().cast::<u16>();
    entry.guid_view = Some(guid_view);
    entry.location_view = Some(loc_view);
    entry.label_loaded = true;
    Ok((guid_ptr, loc_ptr))
}

// ============================================================================
// Primary Manager Vtable (`mfnetsrc.dll` `0x12c128`, 11 slots)
// ============================================================================

unsafe extern "win64" fn mgr_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_MANAGERS.query_interface(this, IFACE_MANAGER, riid, ppv)
}

unsafe extern "win64" fn mgr_add_ref(this: *mut c_void) -> u32 {
    LIVE_MANAGERS.add_ref(this, IFACE_MANAGER)
}

unsafe extern "win64" fn mgr_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_MANAGERS.release(this, IFACE_MANAGER);
    drop(dropped);
    refs
}

/// Slot 3 (`0x1b1b0`): `GetCacheLocation(LPCWSTR *ppszLocation)`
unsafe extern "win64" fn mgr_get_cache_location(
    this: *mut c_void,
    ppsz_location: *mut LPCWSTR,
) -> HRESULT {
    let Some(out_span) = capture_out_span(ppsz_location) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let ptr = {
        let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.playlist_location_view
            .as_ref()
            .map_or(rt.empty_view.as_ptr(), ProcessView::as_ptr)
            .cast::<u16>() as LPCWSTR
    };
    if !out_span.publish(None, || ppsz_location.write_unaligned(ptr)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 4 (`0x90c0`): `GetCacheEntryCount(DWORD *pcEntries)`
unsafe extern "win64" fn mgr_get_cache_entry_count(
    this: *mut c_void,
    pc_entries: *mut DWORD,
) -> HRESULT {
    let Some(out_span) = capture_out_span(pc_entries) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let count = {
        let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.entries.len() as DWORD
    };
    if !out_span.publish(None, || pc_entries.write_unaligned(count)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 5 (`0x1ad50`): `GetCacheEntryGuid(DWORD dwSeq, LPCWSTR *ppszGuid)`
unsafe extern "win64" fn mgr_get_cache_entry_guid(
    this: *mut c_void,
    dw_seq: DWORD,
    ppsz_guid: *mut LPCWSTR,
) -> HRESULT {
    let Some(out_span) = capture_out_span(ppsz_guid) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let (guid_ptr, _) = match ensure_entry_label(&state, dw_seq) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !out_span.publish(None, || ppsz_guid.write_unaligned(guid_ptr)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 6 (`0x1ae90`): `GetCacheEntryLocation(DWORD dwSeq, LPCWSTR *ppszLocation)`
unsafe extern "win64" fn mgr_get_cache_entry_location(
    this: *mut c_void,
    dw_seq: DWORD,
    ppsz_location: *mut LPCWSTR,
) -> HRESULT {
    let Some(out_span) = capture_out_span(ppsz_location) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let (_, loc_ptr) = match ensure_entry_label(&state, dw_seq) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !out_span.publish(None, || ppsz_location.write_unaligned(loc_ptr)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 7 (`0x1a1f0`): `DeleteCacheEntry(DWORD dwSeq)`
///
/// Preserves receiver, sequence, and label-state validation (`E_INVALIDARG` /
/// `E_FAIL`), and rejects destructive cache deletion with `E_NOTIMPL`.
unsafe extern "win64" fn mgr_delete_cache_entry(this: *mut c_void, dw_seq: DWORD) -> HRESULT {
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = rt.entries.iter().find(|e| e.seq == dw_seq) else {
        return E_INVALIDARG;
    };
    if !entry.label_loaded {
        return E_FAIL;
    }
    E_NOTIMPL
}

/// Slot 8 (`0x1a170`): `DeleteAllCacheEntries()`
///
/// Preserves receiver validation (`E_INVALIDARG`) and rejects destructive
/// cache deletion with `E_NOTIMPL`.
unsafe extern "win64" fn mgr_delete_all_cache_entries(this: *mut c_void) -> HRESULT {
    let Some((_, _state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    E_NOTIMPL
}

/// Slot 9 (`0x1a230`): `DeletePlaylistCache()`
///
/// Preserves receiver validation (`E_INVALIDARG`) and rejects destructive
/// cache deletion with `E_NOTIMPL`.
unsafe extern "win64" fn mgr_delete_playlist_cache(this: *mut c_void) -> HRESULT {
    let Some((_, _state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    E_NOTIMPL
}

/// Slot 10 (`0x1d6a0`): `Shutdown()`
unsafe extern "win64" fn mgr_shutdown(this: *mut c_void) -> HRESULT {
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_MANAGER) else {
        return E_INVALIDARG;
    };
    let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if !rt.shutdown {
        rt.shutdown = true;
        // Retain borrowed ProcessViews in `retired_views` until manager release
        // so previously returned LPCWSTR pointers stay valid for the object's lifetime.
        let old_entries = std::mem::take(&mut rt.entries);
        for entry in old_entries {
            if let Some(v) = entry.guid_view {
                rt.retired_views.push(v);
            }
            if let Some(v) = entry.location_view {
                rt.retired_views.push(v);
            }
        }
    }
    S_OK
}

fn manager_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mgr_query_interface as *const () as usize,
            mgr_add_ref as *const () as usize,
            mgr_release as *const () as usize,
            mgr_get_cache_location as *const () as usize,
            mgr_get_cache_entry_count as *const () as usize,
            mgr_get_cache_entry_guid as *const () as usize,
            mgr_get_cache_entry_location as *const () as usize,
            mgr_delete_cache_entry as *const () as usize,
            mgr_delete_all_cache_entries as *const () as usize,
            mgr_delete_playlist_cache as *const () as usize,
            mgr_shutdown as *const () as usize,
        ]
    })
}

// ============================================================================
// Secondary `IPropertyStore` Vtable (`mfnetsrc.dll` `0x12c0d0`, 8 slots)
// ============================================================================

unsafe extern "win64" fn ps_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_MANAGERS.query_interface(this, IFACE_PROPSTORE, riid, ppv)
}

unsafe extern "win64" fn ps_add_ref(this: *mut c_void) -> u32 {
    LIVE_MANAGERS.add_ref(this, IFACE_PROPSTORE)
}

unsafe extern "win64" fn ps_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_MANAGERS.release(this, IFACE_PROPSTORE);
    drop(dropped);
    refs
}

/// Slot 3 (`0x1b0b0`): `IPropertyStore::GetCount(DWORD *cProps)`
unsafe extern "win64" fn ps_get_count(this: *mut c_void, pc_props: *mut DWORD) -> HRESULT {
    if pc_props.is_null() {
        return E_INVALIDARG;
    }
    let Some(out_span) = capture_out_span(pc_props) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_PROPSTORE) else {
        return E_INVALIDARG;
    };
    let count = {
        let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        rt.properties.len() as DWORD
    };
    if !out_span.publish(None, || pc_props.write_unaligned(count)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 4 (`0x1ac90`): `IPropertyStore::GetAt(DWORD iProp, PROPERTYKEY *pkey)`
unsafe extern "win64" fn ps_get_at(
    this: *mut c_void,
    i_prop: DWORD,
    pkey: *mut PropertyKey,
) -> HRESULT {
    if pkey.is_null() {
        return E_POINTER;
    }
    let Some(out_span) = capture_out_span(pkey) else {
        return E_POINTER;
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_PROPSTORE) else {
        return E_INVALIDARG;
    };
    let key = {
        let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let Some(item) = rt.properties.get(i_prop as usize) else {
            return MF_E_PROPERTY_NOT_FOUND;
        };
        item.key
    };
    if !out_span.publish(None, || pkey.write_unaligned(key)) {
        return E_POINTER;
    }
    S_OK
}

/// Slot 5 (`0x1b500`): `IPropertyStore::GetValue(const PROPERTYKEY *key, PROPVARIANT *pv)`
unsafe extern "win64" fn ps_get_value(
    this: *mut c_void,
    key: *const PropertyKey,
    pv: *mut u8,
) -> HRESULT {
    let Some(out_span) = capture_out_bytes(pv, PROPVARIANT_SIZE) else {
        return E_POINTER;
    };
    let target_key = match read_guest_unaligned(key) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let Some((_, state)) = LIVE_MANAGERS.pin(this, IFACE_PROPSTORE) else {
        return E_INVALIDARG;
    };
    let snap = {
        let rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let Some(item) = rt.properties.iter().find(|p| p.key == target_key) else {
            return MF_E_PROPERTY_NOT_FOUND;
        };
        item.value.snapshot()
    };
    // Publish outside the lock; COM AddRef callbacks (if VT_UNKNOWN/VT_DISPATCH)
    // run with no lock held and `OutputSpan` revalidates the destination span.
    snap.publish_to(pv, &out_span)
}

/// Slot 6 (`0x1d560`): `IPropertyStore::SetValue(const PROPERTYKEY *key, const PROPVARIANT *propvar)`
unsafe extern "win64" fn ps_set_value(
    this: *mut c_void,
    key: *const PropertyKey,
    propvar: *const u8,
) -> HRESULT {
    let target_key = match read_guest_unaligned(key) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let Some((base, state)) = LIVE_MANAGERS.pin(this, IFACE_PROPSTORE) else {
        return E_INVALIDARG;
    };
    // Snapshot and retain any VT_UNKNOWN/VT_DISPATCH outside the manager lock.
    let new_value = match OwnedPropValue::from_guest(propvar) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Revalidate that the object is still live in `LIVE_MANAGERS` after any
    // guest AddRef callback during `OwnedPropValue::from_guest`.
    let still_live = LIVE_MANAGERS
        .0
        .pin(base)
        .is_some_and(|cur| Arc::ptr_eq(&cur, &state));
    if !still_live {
        drop(new_value);
        return E_INVALIDARG;
    }

    let displaced = {
        let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let pos = rt.properties.iter().position(|p| p.key == target_key);
        if let Some(idx) = pos {
            Some(std::mem::replace(&mut rt.properties[idx].value, new_value))
        } else {
            if rt.properties.len() >= MAX_PROPERTIES {
                drop(rt);
                drop(new_value);
                return E_OUTOFMEMORY;
            }
            rt.properties.push(PropertyEntry {
                key: target_key,
                value: new_value,
            });
            None
        }
    };
    // Release any replaced COM value outside the lock.
    drop(displaced);
    S_OK
}

/// Slot 7 (`0xa560`): `IPropertyStore::Commit()`
unsafe extern "win64" fn ps_commit(this: *mut c_void) -> HRESULT {
    let Some((_, _state)) = LIVE_MANAGERS.pin(this, IFACE_PROPSTORE) else {
        return E_INVALIDARG;
    };
    S_OK
}

fn propstore_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_query_interface as *const () as usize,
            ps_add_ref as *const () as usize,
            ps_release as *const () as usize,
            ps_get_count as *const () as usize,
            ps_get_at as *const () as usize,
            ps_get_value as *const () as usize,
            ps_set_value as *const () as usize,
            ps_commit as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported Factory: `mf.dll!MFCreateCacheManager`
// ============================================================================

/// `HRESULT WINAPI MFCreateCacheManager(LPCWSTR pszUrl, void **ppCacheManager)`
///
/// Exported by `mf.dll` (delay-loaded from `mfnetsrc.dll!MFCreateCacheManager`
/// RVA `0x1e2b0`). Reads an existing guest WinINet playlist cache entry for the
/// normalized `mms://<host>/<path>` key, verifies the 28-byte header magic and
/// entry table (`LoadEntries` RVA `0x1be74`), and returns `S_OK` when a complete
/// cached playlist (<= 20 entries) is loaded or `S_FALSE` otherwise.
pub unsafe extern "win64" fn MFCreateCacheManager(
    psz_url: LPCWSTR,
    pp_cache_manager: *mut *mut c_void,
) -> HRESULT {
    let Some(out_span) = capture_out_span(pp_cache_manager) else {
        return E_POINTER;
    };
    // Snapshot `psz_url` before zeroing `*pp_cache_manager` so aliasing inputs are safe.
    let raw_bytes = if psz_url.is_null() {
        let _ = out_span.publish(None, || pp_cache_manager.write_unaligned(null_mut()));
        return E_INVALIDARG;
    } else {
        match read_terminated_bytes::<2>(psz_url as usize, MAX_URL_CHARS) {
            Ok(b) => b,
            Err(code) => {
                let _ = out_span.publish(None, || pp_cache_manager.write_unaligned(null_mut()));
                return if code == err::ERROR_INSUFFICIENT_BUFFER {
                    E_INVALIDARG
                } else {
                    E_POINTER
                };
            }
        }
    };
    if !out_span.publish(None, || pp_cache_manager.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let units: Vec<u16> = raw_bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let Ok(url_str) = String::from_utf16(&units) else {
        return E_INVALIDARG;
    };
    let cache_key = match parse_and_normalize_url(&url_str) {
        Ok(k) => k,
        Err(hr) => return hr,
    };

    let empty_view = match alloc_wide_view("") {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    // Snapshot the verified guest WinINet playlist cache entry and parse entries.
    let (playlist_location_view, entries, result_hr) =
        match cache_snapshot(&cache_key, MAX_PLAYLIST_BYTES) {
            Ok((local_path, bytes)) if !local_path.is_empty() => {
                let loc_view = match alloc_wide_view(&local_path) {
                    Ok(v) => v,
                    Err(hr) => return hr,
                };
                match parse_playlist_bytes(&bytes) {
                    Some(parsed) => {
                        let complete = parsed.entries.len() <= PLAYLIST_MAX_COMPLETE_ENTRIES
                            && is_playlist_cache_complete(&parsed);
                        let list = parsed
                            .entries
                            .into_iter()
                            .map(|e| PlaylistEntryState {
                                seq: e.seq,
                                flags: e.flags,
                                hash: e.hash,
                                guid_name: None,
                                guid_view: None,
                                label_loaded: false,
                                location_view: None,
                            })
                            .collect();
                        let hr = if complete { S_OK } else { S_FALSE };
                        (Some(loc_view), list, hr)
                    }
                    None => (Some(loc_view), Vec::new(), S_FALSE),
                }
            }
            Ok(_)
            | Err(err::ERROR_FILE_NOT_FOUND)
            | Err(err::ERROR_MORE_DATA)
            | Err(err::ERROR_INSUFFICIENT_BUFFER) => (None, Vec::new(), S_FALSE),
            Err(code) => return hresult_from_win32(code),
        };

    let state = Arc::new(CacheManagerState {
        runtime: Mutex::new(ManagerRuntime {
            shutdown: false,
            playlist_location_view,
            empty_view,
            retired_views: Vec::new(),
            entries,
            properties: Vec::new(),
        }),
    });

    let raw_mgr = match LIVE_MANAGERS
        .0
        .alloc_interfaces([manager_vtable(), propstore_vtable()], state)
    {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    if !out_span.publish(None, || pp_cache_manager.write_unaligned(raw_mgr)) {
        let (_, dropped) = LIVE_MANAGERS.release(raw_mgr, IFACE_MANAGER);
        drop(dropped);
        return E_POINTER;
    }

    result_hr
}

// ============================================================================
// Native Unit Tests (must remain strictly at the bottom for win32-rt/build.rs)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles;
    use crate::kernel32::file::{CreateFileW, ReadFile, WriteFile};
    use crate::misc::combase::interface::method as validated_com_method;
    use crate::misc::ole32::PropVariantClear;
    use crate::misc::wininet::{
        CommitUrlCacheEntryW, CreateUrlCacheEntryW, DeleteUrlCacheEntryW,
    };
    use crate::strings;
    use crate::types::{FALSE, FILETIME, HANDLE, INVALID_HANDLE_VALUE, TRUE};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x0000_0007;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const NORMAL_CACHE_ENTRY: u32 = 0x1;

    unsafe fn read_exact_test_handle(handle: HANDLE, dst: &mut [u8]) {
        let mut total = 0usize;
        while total < dst.len() {
            let chunk = (dst.len() - total).min(u32::MAX as usize) as u32;
            let mut got: u32 = 0;
            assert_ne!(
                ReadFile(
                    handle,
                    dst[total..].as_mut_ptr().cast(),
                    chunk,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_ne!(got, 0);
            total += got as usize;
        }
    }

    struct TestCacheEntry {
        url: String,
        local_path: String,
    }

    impl TestCacheEntry {
        unsafe fn commit(url: &str, ext: &str, payload: &[u8]) -> Self {
            let url_w = strings::to_wide_z(url);
            let ext_w = strings::to_wide_z(ext);
            let mut local_buf = [0u16; 260];
            assert_eq!(
                CreateUrlCacheEntryW(
                    url_w.as_ptr(),
                    payload.len() as u32,
                    ext_w.as_ptr(),
                    local_buf.as_mut_ptr(),
                    0,
                ),
                TRUE,
                "CreateUrlCacheEntryW failed for {url}"
            );
            let local_path = strings::read_wide_z(local_buf.as_ptr(), local_buf.len());
            let h = CreateFileW(
                local_buf.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                0,
                null_mut(),
            );
            assert!(h != INVALID_HANDLE_VALUE && !h.is_null());
            let mut written: u32 = 0;
            if !payload.is_empty() {
                assert_eq!(
                    WriteFile(
                        h,
                        payload.as_ptr().cast(),
                        payload.len() as u32,
                        &mut written,
                        null_mut(),
                    ),
                    TRUE
                );
                assert_eq!(written as usize, payload.len());
            }
            assert!(handles::close(h));
            assert_eq!(
                CommitUrlCacheEntryW(
                    url_w.as_ptr(),
                    local_buf.as_ptr(),
                    FILETIME::default(),
                    FILETIME::default(),
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    ext_w.as_ptr(),
                    null_mut(),
                ),
                TRUE,
                "CommitUrlCacheEntryW failed for {url}"
            );
            Self {
                url: url.to_owned(),
                local_path,
            }
        }
    }

    impl Drop for TestCacheEntry {
        fn drop(&mut self) {
            let url_w = strings::to_wide_z(&self.url);
            unsafe {
                let _ = DeleteUrlCacheEntryW(url_w.as_ptr());
            }
        }
    }

    fn build_playlist_blob(
        flags: u32,
        scheme: &str,
        entries: &[(u32, u32, [u8; 20])],
    ) -> Vec<u8> {
        let scheme_units: Vec<u16> = scheme.encode_utf16().collect();
        let cb_header = (PLAYLIST_HEADER_MIN_SIZE + scheme_units.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&cb_header.to_le_bytes());
        out.extend_from_slice(&PLAYLIST_HEADER_MAGIC);
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for u in scheme_units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        for (seq, eflags, hash) in entries {
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&eflags.to_le_bytes());
            out.extend_from_slice(hash);
        }
        out
    }

    unsafe fn call_slot(obj: *mut c_void, slot: usize, a1: u64, a2: u64) -> u64 {
        let func = validated_com_method(obj, slot).expect("validated slot");
        crate::call_guest8(func, obj as u64, a1, a2, 0, 0, 0, 0, 0)
    }

    #[test]
    fn loads_verified_playlist_and_entry_readback_from_guest_wininet_cache() {
        let _mount = crate::misc::wininet::tests::mount_content_cache();
        unsafe {
            let hash1: [u8; 20] = [
                0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0xdc,
                0xed, 0xfe, 0x0f, 0x11, 0x22, 0x33, 0x44,
            ];
            let hash2: [u8; 20] = [
                0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
                0xef, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60,
            ];
            let guid_url1 = format_entry_guid_url(&hash1);
            let guid_url2 = format_entry_guid_url(&hash2);
            let payload1 = b"PLAYLIST440_ENTRY_ONE_DATA";
            let payload2 = b"PLAYLIST440_ENTRY_TWO_DATA";

            let _entry1 = TestCacheEntry::commit(&guid_url1, "asf", payload1);
            let _entry2 = TestCacheEntry::commit(&guid_url2, "asf", payload2);

            let playlist_blob = build_playlist_blob(
                PLAYLIST_FLAG_COMPLETE,
                "http",
                &[
                    (1, ENTRY_FLAG_COMPLETE | ENTRY_FLAG_HAS_GUID, hash1),
                    (2, ENTRY_FLAG_COMPLETE | ENTRY_FLAG_HAS_GUID, hash2),
                ],
            );
            let playlist = TestCacheEntry::commit(
                "mms://native440.local/streams/demo.wvx",
                "wvx",
                &playlist_blob,
            );

            // Call using HTTP URL with port, query, and fragment: must normalize to
            // `mms://native440.local/streams/demo.wvx`.
            let req_url =
                strings::to_wide_z("http://native440.local:8080/streams/demo.wvx?k=1#frag");
            let mut mgr: *mut c_void = null_mut();
            assert_eq!(MFCreateCacheManager(req_url.as_ptr(), &mut mgr), S_OK);
            assert!(!mgr.is_null());

            // Slot 3: GetCacheLocation (unaligned output pointer check too).
            let mut loc_unaligned = [0u8; 16];
            let loc_ptr_slot = loc_unaligned.as_mut_ptr().add(1).cast::<LPCWSTR>();
            assert_eq!(call_slot(mgr, 3, loc_ptr_slot as u64, 0) as HRESULT, S_OK);
            let loc_ptr = loc_ptr_slot.read_unaligned();
            assert!(!loc_ptr.is_null());
            assert_eq!(strings::read_wide_z(loc_ptr, 512), playlist.local_path);

            // Slot 4: GetCacheEntryCount.
            let mut count: DWORD = 0;
            assert_eq!(
                call_slot(mgr, 4, (&mut count as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(count, 2);

            // Slot 5 & 6: GetCacheEntryGuid & GetCacheEntryLocation + real file readback.
            let mut g1: LPCWSTR = null_mut();
            let mut l1: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr, 5, 1, (&mut g1 as *mut LPCWSTR) as u64) as HRESULT,
                S_OK
            );
            assert_eq!(strings::read_wide_z(g1, 256), guid_url1);
            assert_eq!(
                call_slot(mgr, 6, 1, (&mut l1 as *mut LPCWSTR) as u64) as HRESULT,
                S_OK
            );
            let l1_path = strings::read_wide_z(l1, 512);
            assert_eq!(l1_path, _entry1.local_path);

            let fh = CreateFileW(
                l1,
                GENERIC_READ,
                FILE_SHARE_READ_WRITE_DELETE,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert!(fh != INVALID_HANDLE_VALUE && !fh.is_null());
            let mut read_back = vec![0u8; payload1.len()];
            read_exact_test_handle(fh, &mut read_back);
            assert!(handles::close(fh));
            assert_eq!(read_back.as_slice(), payload1);

            // Slots 7..9: preserve E_INVALIDARG/E_FAIL, reject deletion with E_NOTIMPL.
            assert_eq!(call_slot(mgr, 7, 99, 0) as HRESULT, E_INVALIDARG);
            assert_eq!(call_slot(mgr, 7, 2, 0) as HRESULT, E_FAIL);
            assert_eq!(call_slot(mgr, 7, 1, 0) as HRESULT, E_NOTIMPL);

            // Second entry and missing seq.
            let mut l2: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr, 6, 2, (&mut l2 as *mut LPCWSTR) as u64) as HRESULT,
                S_OK
            );
            assert_eq!(strings::read_wide_z(l2, 512), _entry2.local_path);
            let mut bad_loc: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr, 6, 99, (&mut bad_loc as *mut LPCWSTR) as u64) as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(call_slot(mgr, 7, 2, 0) as HRESULT, E_NOTIMPL);
            assert_eq!(call_slot(mgr, 8, 0, 0) as HRESULT, E_NOTIMPL);
            assert_eq!(call_slot(mgr, 9, 0, 0) as HRESULT, E_NOTIMPL);

            // Original guest WinINet cache remains intact after rejected deletes.
            let mut mgr2: *mut c_void = null_mut();
            assert_eq!(MFCreateCacheManager(req_url.as_ptr(), &mut mgr2), S_OK);
            let mut loc2: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr2, 3, (&mut loc2 as *mut LPCWSTR) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(strings::read_wide_z(loc2, 512), playlist.local_path);
            let mut l1_again: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr2, 6, 1, (&mut l1_again as *mut LPCWSTR) as u64) as HRESULT,
                S_OK
            );
            assert_eq!(strings::read_wide_z(l1_again, 512), _entry1.local_path);
            assert_eq!(call_slot(mgr2, 2, 0, 0) as u32, 0);

            // Shutdown clears loaded entries while preserving manager validity.
            assert_eq!(call_slot(mgr, 10, 0, 0) as HRESULT, S_OK);
            assert_eq!(
                call_slot(mgr, 4, (&mut count as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(count, 0);

            assert_eq!(call_slot(mgr, 2, 0, 0) as u32, 0);
        }
    }

    #[test]
    fn rejects_invalid_urls_and_reports_s_false_on_miss_or_corrupt_cache() {
        let _mount = crate::misc::wininet::tests::mount_content_cache();
        unsafe {
            // Null / bad out pointer & null / file / credential URLs.
            let ok_url = strings::to_wide_z("http://miss440.local/none.wvx");
            assert_eq!(MFCreateCacheManager(ok_url.as_ptr(), null_mut()), E_POINTER);

            let mut mgr: *mut c_void = null_mut();
            assert_eq!(MFCreateCacheManager(null_mut(), &mut mgr), E_INVALIDARG);
            assert!(mgr.is_null());

            let file_url = strings::to_wide_z("file:///C:/temp/test.wvx");
            assert_eq!(
                MFCreateCacheManager(file_url.as_ptr(), &mut mgr),
                E_INVALIDARG
            );
            let cred_url = strings::to_wide_z("http://user:pass@miss440.local/a.wvx");
            assert_eq!(
                MFCreateCacheManager(cred_url.as_ptr(), &mut mgr),
                E_INVALIDARG
            );

            // Cache miss -> S_FALSE with 0 entries and empty cache location.
            assert_eq!(MFCreateCacheManager(ok_url.as_ptr(), &mut mgr), S_FALSE);
            assert!(!mgr.is_null());
            let mut loc: LPCWSTR = null_mut();
            let mut count: DWORD = 7;
            assert_eq!(
                call_slot(mgr, 3, (&mut loc as *mut LPCWSTR) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(strings::read_wide_z(loc, 64), "");
            assert_eq!(
                call_slot(mgr, 4, (&mut count as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(count, 0);
            assert_eq!(call_slot(mgr, 2, 0, 0) as u32, 0);

            // Corrupt magic -> S_FALSE with 0 entries.
            let _corrupt = TestCacheEntry::commit(
                "mms://corrupt440.local/bad.wvx",
                "wvx",
                &[0x1c, 0, 0, 0, 0xde, 0xad, 0xbe, 0xef, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0, 0],
            );
            let bad_url = strings::to_wide_z("http://corrupt440.local/bad.wvx");
            assert_eq!(MFCreateCacheManager(bad_url.as_ptr(), &mut mgr), S_FALSE);
            assert_eq!(
                call_slot(mgr, 4, (&mut count as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(count, 0);
            assert_eq!(call_slot(mgr, 2, 0, 0) as u32, 0);

            // Incomplete entry flags -> S_FALSE, but entry is still loaded and missing entry
            // cache label returns MF_E_NET_NOCACHE.
            let missing_hash = [0x55u8; 20];
            let incomplete_blob = build_playlist_blob(
                PLAYLIST_FLAG_COMPLETE,
                "http",
                &[(1, ENTRY_FLAG_HAS_GUID, missing_hash)],
            );
            let _inc = TestCacheEntry::commit(
                "mms://incomplete440.local/inc.wvx",
                "wvx",
                &incomplete_blob,
            );
            let inc_url = strings::to_wide_z("http://incomplete440.local/inc.wvx");
            assert_eq!(MFCreateCacheManager(inc_url.as_ptr(), &mut mgr), S_FALSE);
            assert_eq!(
                call_slot(mgr, 4, (&mut count as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(count, 1);
            let mut miss_loc: LPCWSTR = null_mut();
            assert_eq!(
                call_slot(mgr, 6, 1, (&mut miss_loc as *mut LPCWSTR) as u64) as HRESULT,
                MF_E_NET_NOCACHE
            );
            // DeleteCacheEntry before label load -> E_FAIL (retail 0x1a214).
            assert_eq!(call_slot(mgr, 7, 1, 0) as HRESULT, E_FAIL);
            assert_eq!(call_slot(mgr, 2, 0, 0) as u32, 0);
        }
    }

    #[test]
    fn property_store_roundtrip_identity_and_reentrant_callback_safety() {
        #[repr(C)]
        struct ReentrantObj {
            vtbl: *const usize,
            refs: AtomicU32,
            ps: *mut c_void,
            reentered: AtomicBool,
        }

        unsafe extern "win64" fn ro_qi(
            this: *mut ReentrantObj,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            if riid.read_unaligned() == IID_IUnknown {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                ppv.write_unaligned(this.cast());
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn ro_add_ref(this: *mut ReentrantObj) -> u32 {
            let next = (*this).refs.fetch_add(1, Ordering::AcqRel) + 1;
            let ps = (*this).ps;
            if !ps.is_null() && !(*this).reentered.swap(true, Ordering::AcqRel) {
                // Re-enter IPropertyStore::GetCount from inside AddRef callback!
                let mut c: DWORD = 99;
                assert_eq!(
                    call_slot(ps, 3, (&mut c as *mut DWORD) as u64, 0) as HRESULT,
                    S_OK
                );
                assert_eq!(c, 2);
            }
            next
        }
        unsafe extern "win64" fn ro_release(this: *mut ReentrantObj) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }

        static RO_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let ro_vtbl = register_vtable_once(&RO_VTBL, || {
            [
                ro_qi as *const () as usize,
                ro_add_ref as *const () as usize,
                ro_release as *const () as usize,
            ]
        });

        unsafe {
            let url = strings::to_wide_z("http://props440.local/p.wvx");
            let mut mgr: *mut c_void = null_mut();
            assert_eq!(MFCreateCacheManager(url.as_ptr(), &mut mgr), S_FALSE);

            // QI -> IPropertyStore at mgr + 8, and back to canonical IUnknown == mgr.
            let mut ps: *mut c_void = null_mut();
            assert_eq!(
                call_slot(
                    mgr,
                    0,
                    (&IID_IPROPERTYSTORE as *const Guid) as u64,
                    (&mut ps as *mut *mut c_void) as u64
                ) as HRESULT,
                S_OK
            );
            assert_eq!(ps as usize, (mgr as usize) + size_of::<usize>());

            let mut unk: *mut c_void = null_mut();
            assert_eq!(
                call_slot(
                    ps,
                    0,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut unk as *mut *mut c_void) as u64
                ) as HRESULT,
                S_OK
            );
            assert_eq!(unk, mgr);
            assert_eq!(call_slot(unk, 2, 0, 0) as u32, 2);

            // Empty store checks (including null GetCount -> E_INVALIDARG).
            assert_eq!(call_slot(ps, 3, 0, 0) as HRESULT, E_INVALIDARG);
            let mut c: DWORD = 7;
            assert_eq!(
                call_slot(ps, 3, (&mut c as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(c, 0);
            let mut out_key = PropertyKey {
                fmtid: IID_IUnknown,
                pid: 0,
            };
            assert_eq!(
                call_slot(ps, 4, 0, (&mut out_key as *mut PropertyKey) as u64) as HRESULT,
                MF_E_PROPERTY_NOT_FOUND
            );

            // Set VT_UI4 and VT_LPWSTR properties.
            let k1 = PropertyKey {
                fmtid: guid("11111111-2222-3333-4444-555555555555"),
                pid: 1,
            };
            let mut pv_u4 = [0u8; PROPVARIANT_SIZE];
            pv_u4[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            pv_u4[8..12].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            assert_eq!(
                call_slot(
                    ps,
                    6,
                    (&k1 as *const PropertyKey) as u64,
                    pv_u4.as_ptr() as u64
                ) as HRESULT,
                S_OK
            );

            let k2 = PropertyKey {
                fmtid: guid("11111111-2222-3333-4444-555555555555"),
                pid: 2,
            };
            let wstr = strings::to_wide_z("playlist440-value");
            let mut pv_str = [0u8; PROPVARIANT_SIZE];
            pv_str[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
            pv_str[8..16].copy_from_slice(&(wstr.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                call_slot(
                    ps,
                    6,
                    (&k2 as *const PropertyKey) as u64,
                    pv_str.as_ptr() as u64
                ) as HRESULT,
                S_OK
            );

            // Set VT_UNKNOWN triggering re-entrant GetCount inside AddRef.
            let k3 = PropertyKey {
                fmtid: guid("11111111-2222-3333-4444-555555555555"),
                pid: 3,
            };
            let mut robj = ReentrantObj {
                vtbl: ro_vtbl,
                refs: AtomicU32::new(1),
                ps,
                reentered: AtomicBool::new(false),
            };
            let mut pv_unk = [0u8; PROPVARIANT_SIZE];
            pv_unk[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
            pv_unk[8..16].copy_from_slice(&((&mut robj as *mut ReentrantObj) as usize).to_le_bytes());
            assert_eq!(
                call_slot(
                    ps,
                    6,
                    (&k3 as *const PropertyKey) as u64,
                    pv_unk.as_ptr() as u64
                ) as HRESULT,
                S_OK
            );
            assert!(robj.reentered.load(Ordering::Acquire));
            assert_eq!(robj.refs.load(Ordering::Acquire), 2);

            // Reject self/manager COM references to prevent reference cycles.
            let k_self = PropertyKey {
                fmtid: guid("11111111-2222-3333-4444-555555555555"),
                pid: 4,
            };
            let mut pv_self = [0u8; PROPVARIANT_SIZE];
            pv_self[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
            pv_self[8..16].copy_from_slice(&(mgr as usize).to_le_bytes());
            assert_eq!(
                call_slot(
                    ps,
                    6,
                    (&k_self as *const PropertyKey) as u64,
                    pv_self.as_ptr() as u64
                ) as HRESULT,
                E_INVALIDARG
            );
            pv_self[8..16].copy_from_slice(&(ps as usize).to_le_bytes());
            assert_eq!(
                call_slot(
                    ps,
                    6,
                    (&k_self as *const PropertyKey) as u64,
                    pv_self.as_ptr() as u64
                ) as HRESULT,
                E_INVALIDARG
            );

            // Read back string, VT_UNKNOWN, count & Commit.
            assert_eq!(
                call_slot(ps, 3, (&mut c as *mut DWORD) as u64, 0) as HRESULT,
                S_OK
            );
            assert_eq!(c, 3);
            let mut out_pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                call_slot(
                    ps,
                    5,
                    (&k2 as *const PropertyKey) as u64,
                    out_pv.as_mut_ptr() as u64
                ) as HRESULT,
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_pv[0], out_pv[1]]), VT_LPWSTR);
            let out_wptr = usize::from_le_bytes(out_pv[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(strings::read_wide_z(out_wptr, 128), "playlist440-value");
            assert_eq!(PropVariantClear(out_pv.as_mut_ptr()), S_OK);

            let mut out_unk = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                call_slot(
                    ps,
                    5,
                    (&k3 as *const PropertyKey) as u64,
                    out_unk.as_mut_ptr() as u64
                ) as HRESULT,
                S_OK
            );
            assert_eq!(u16::from_le_bytes([out_unk[0], out_unk[1]]), VT_UNKNOWN);
            assert_eq!(
                usize::from_le_bytes(out_unk[8..16].try_into().unwrap()),
                (&mut robj as *mut ReentrantObj) as usize
            );
            assert_eq!(robj.refs.load(Ordering::Acquire), 3);
            assert_eq!(PropVariantClear(out_unk.as_mut_ptr()), S_OK);
            assert_eq!(robj.refs.load(Ordering::Acquire), 2);
            assert_eq!(call_slot(ps, 7, 0, 0) as HRESULT, S_OK);

            // Releasing manager & ps drops stored VT_UNKNOWN reference cleanly.
            assert_eq!(call_slot(ps, 2, 0, 0) as u32, 1);
            assert_eq!(call_slot(mgr, 2, 0, 0) as u32, 0);
            assert_eq!(robj.refs.load(Ordering::Acquire), 1);
        }
    }
}
