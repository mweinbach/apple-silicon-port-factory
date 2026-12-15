//! Retail-verified local file-backed Media Foundation plugin & block-map
//! factories for `mf.dll`:
//! - `MFCreateFileSchemePlugin` (`IMFSchemeHandler` over guest VFS)
//! - `MFCreateFileBlockMap` (`IMFBlockMap` + `IMFMediaBuffer` over guest VFS)
//!
//! # Static factual ABI evidence
//! 1. `MFCreateFileSchemePlugin`:
//!    - Retail `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`, SHA-256
//!      `0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`)
//!      forwards `MFCreateFileSchemePlugin` (ord `#38`) to
//!      `MFCORE.MFCreateFileSchemePlugin`.
//!    - Retail x64 `mfcore.dll` `10.0.26100.9818` (`ImageBase 0x180000000`,
//!      MSDL `91E7583D41a000`, SHA-256
//!      `d292a3ea7aafb9ca0c2364c3441d05dfd2c70f972df43f94532c1e2fb937a1d6`)
//!      and CodeView PDB `mfcore.pdb` (`699EDAC728348F99A9A00B7E7FC64F5E1`):
//!      - Mangled symbol: `?MFCreateFileSchemePlugin@@YAJAEBU_GUID@@PEAPEAX@Z`
//!        (`HRESULT WINAPI MFCreateFileSchemePlugin(REFIID riid, void **ppvHandler)`).
//!      - RVA `0x122b90`: null `ppvHandler` returns `E_INVALIDARG` (`0x80070057`);
//!        zeros `*ppvHandler`, constructs `CFileSchemePlugin` (vtable `0x18035fac0`),
//!        and delegates to `QueryInterface` (`0x180130c80`), which accepts only
//!        `IID_IUnknown` and `IID_IMFSchemeHandler`
//!        (`{6d4c7b74-52a0-4bb7-b0db-55f29f47a668}`), returning `E_NOINTERFACE`
//!        otherwise.
//!      - `BeginCreateObject` (`0x18025dc40`): null `pwszURL` or `pCallback`
//!        returns `E_POINTER`; converts `file:` URL via `MFCreatePathFromURL`,
//!        maps `dwFlags & MF_RESOLUTION_WRITE (0x20000)` to
//!        `MF_ACCESSMODE_READWRITE (3)` else `MF_ACCESSMODE_READ (1)`, and calls
//!        `MFBeginCreateFile(access, MF_OPENMODE_FAIL_IF_NOT_EXIST=0, MF_FILEFLAGS_ALLOW_WRITE_SHARING=2, ...)`.
//!      - `EndCreateObject` (`0x18025e160`): null `pObjectType` or `ppObject`
//!        returns `E_POINTER`; calls `MFEndCreateFile` and sets
//!        `*pObjectType = MF_OBJECT_BYTESTREAM (1)` on success.
//!      - `CancelObjectCreation` (`0x18025dfb0`): null cookie returns `E_POINTER`;
//!        delegates to `MFCancelCreateFile`.
//!    - Security boundary: strictly local guest VFS only. Non-local URL schemes
//!      (`http:`, `https:`, `rtsp:`, `mms:`, etc.) and remote UNC/network
//!      authorities (`file://host/...` where `host` is not empty/`localhost`/drive,
//!      or `\\server\share`) are rejected without network access.
//!
//! 2. `MFCreateFileBlockMap`:
//!    - Retail `mf.dll` `10.0.22621.755` (ord `#37`, RVA `0x42cb0`) delay-loads
//!      `mfnetcore.dll!MFCreateFileBlockMap` (IAT `0x100691f8`).
//!    - Retail `mfnetcore.dll` `10.0.22621.1` (MSDL `EDEC7FB6e6000`, SHA-256
//!      `c030ed4786c7c4aca5cb32c5dcc7bd3cf0e23a42ddc3bcabca9fd837730ea344`):
//!      - `MFCreateFileBlockMap` (ord `#9`, RVA `0x26670`, `retl $0x20` -> 8 args,
//!        all scalar `DWORD` or pointers, zero custom structs; corroborated at
//!        internal caller `0x10026244..0x10026255`):
//!        `HRESULT WINAPI MFCreateFileBlockMap(DWORD cbBlockSize, LPCWSTR lpFileName, DWORD dwDesiredAccess, DWORD dwShareMode, LPSECURITY_ATTRIBUTES lpSecurityAttributes, DWORD dwCreationDisposition, DWORD dwFlagsAndAttributes, IMFBlockMap **ppBlockMap)`.
//!      - Null `ppBlockMap` -> `E_POINTER` (`0x1005e13f`); null `lpFileName`,
//!        zero `cbBlockSize`, or `dwShareMode & FILE_SHARE_WRITE (0x2)` ->
//!        `E_INVALIDARG` (`0x10026a05..a85`); rounds `cbBlockSize` up to actual
//!        disk sector size (`0x10026f2a..39`); opens backing file via `CreateFileW`
//!        (`0x100274d8`); rejects existing file sizes not divisible by the
//!        aligned block size with `E_UNEXPECTED` (`0x1002779c..0x100278b4`).
//!      - `NET::CFileBlockMap` implements `IUnknown` + `IMFBlockMap`
//!        (`IID {64961dd1-1e5b-4494-b685-e6305faefa97}`, `0x10019a08`, 14-slot
//!        vtable `0x10001494`):
//!        `[0] QueryInterface`, `[1] AddRef`, `[2] Release`,
//!        `[3] GetBlockCount(DWORD*)`, `[4] GetBlockSize(DWORD*)`,
//!        `[5] CreateBlock(DWORD*, IMFMediaBuffer**)`,
//!        `[6] TrimEndingBlocks(DWORD)`, `[7] CommitBlock(IMFMediaBuffer*)`,
//!        `[8] GetBlock(DWORD, DWORD, IMFMediaBuffer**)`,
//!        `[9] BeginGetBlock(DWORD, DWORD, IMFAsyncCallback*, IUnknown*)`,
//!        `[10] EndGetBlock(IMFAsyncResult*, IMFMediaBuffer**)`,
//!        `[11] BeginFlush(IMFAsyncCallback*, IUnknown*)`,
//!        `[12] EndFlush(IMFAsyncResult*)`, `[13] Close()`.
//!      - Block buffers (`NET::CFileBlockMap::CFileBuffer`, vtable `0x10001570`)
//!        implement standard SDK `IMFMediaBuffer`
//!        (`{045fa593-8799-42b8-bc8d-8968c6453507}`, `0x1000b29c`) with fixed
//!        size (`SetCurrentLength` returns `E_NOTIMPL`, `0x100ae36f`).
//!
//! 3. Related cache interfaces, verified against the AMD64 Media Feature Packs
//!    for 14393 and 10586. `mfnetcore.dll` 14393 uses a 16-byte `BeginWrite`
//!    input stride (RVA `0xb120`) and 32-byte `EndRead` output stride (`0xa806`).
//!    `mfnetsrc.dll!MFCreateCacheManager` (`0x1e2b0`) takes a wide URL and
//!    output pointer. Its playlist manager has a separate property store.
//!
//! # Parent wiring
//! In `crates/win32-rt/src/misc/mf.rs`:
//! - `mod plugin124;`
//! - `pub use plugin124::{MFCreateFileBlockMap, MFCreateFileSchemePlugin};`
//! - `// @exports MFCreateFileBlockMap MFCreateFileSchemePlugin`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::ErrorKind;
use std::mem::size_of;
use std::os::unix::fs::FileExt;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock};

use crate::com::private::PrivateComTable;
use super::cache_async::{dispatch_completion_callback, retain_targets, GuestComRef};
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::OutputSpan;
use crate::kernel32::file::{
    flush_regular_file, get_file, guest_dos_target, volume_geometry, CreateFileW, FileKind,
    FileObj, GetFullPathNameW, INVALID_HANDLE_VALUE,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::kernel32::threads::CloseHandle;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::{
    MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST, MF_E_SHUTDOWN, MF_E_UNEXPECTED,
    MF_E_UNSUPPORTED_SCHEME,
};
use crate::misc::mfplat::async_work::{async_extension, is_live_native_result, pin_native_result};
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAsyncCallback, IID_IMFMediaBuffer, MFASYNC_CALLBACK_QUEUE_IO,
    MFBeginCreateFile, MFCancelCreateFile, MFCreatePathFromURL,
    MFEndCreateFile, MFPutWorkItem,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::teb;
use crate::types::{
    err, errno_to_win32, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    HRESULT, S_OK,
};

// ============================================================================
// Constants, IIDs & Bounded Resource Limits
// ============================================================================

/// `IID_IMFSchemeHandler` (`mfidl.h`, corroborated at `mfcore.dll` `0x18037cad0`).
const IID_IMF_SCHEME_HANDLER: Guid = guid("6d4c7b74-52a0-4bb7-b0db-55f29f47a668");

/// `IID_IMFBlockMap` (corroborated at `mfnetcore.dll` `0x10019a08`).
const IID_IMF_BLOCK_MAP: Guid = guid("64961dd1-1e5b-4494-b685-e6305faefa97");

const MF_RESOLUTION_WRITE: u32 = 0x0002_0000;
const MF_ACCESSMODE_READ: u32 = 1;
const MF_ACCESSMODE_READWRITE: u32 = 3;
const MF_OPENMODE_FAIL_IF_NOT_EXIST: u32 = 0;
const MF_FILEFLAGS_ALLOW_WRITE_SHARING: u32 = 2;
const MF_OBJECT_BYTESTREAM: u32 = 1;

const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
const GENERIC_ALL_ACCESS: u32 = 0x1000_0000;
const FILE_READ_DATA_ACCESS: u32 = 0x0000_0001;
const FILE_WRITE_DATA_ACCESS: u32 = 0x0000_0002;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const SECURITY_ATTRIBUTES_WIN64_SIZE: usize = 24;

const MAX_URL_CHARS: usize = 32_768;
const MAX_PATH_CHARS: usize = 32_768;
const MAX_BLOCK_SIZE: u32 = 16 * 1024 * 1024;
const MAX_MAPPED_BLOCKS: usize = 1024;
const MAX_TOTAL_MAPPED_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PENDING_ASYNC_OPS: usize = 256;
const MAX_LIVE_SCHEME_PLUGINS: usize = 256;
const MAX_LIVE_BLOCK_MAPS: usize = 256;
const MAX_LIVE_FILE_BUFFERS: usize = 4096;
const MAX_LIVE_JOBS: usize = 512;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

// ============================================================================
// Private Allocation Identities & Guest-Isolated COM Object Registries
// ============================================================================

static LIVE_SCHEME_PLUGINS: LazyLock<PrivateComTable<FileSchemeState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_SCHEME_PLUGINS));
static LIVE_BLOCK_MAPS: LazyLock<PrivateComTable<FileBlockMapState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_BLOCK_MAPS));

/// A byte cache can serialize file operations only for our local block maps.
/// The COM address alone is reusable after the final Release.
pub(super) unsafe fn local_block_map_id(ptr: *mut c_void) -> Option<u64> {
    LIVE_BLOCK_MAPS.pin(ptr).map(|map| map.owner_id)
}

/// Byte-cache workers already run on an MF queue. Use the same disk I/O
/// as BeginGetBlock and BeginFlush without waiting on a second work item
/// while holding the cache allocator lock.
pub(super) struct LocalBlockMap(Arc<FileBlockMapState>);

impl LocalBlockMap {
    pub(super) unsafe fn pin(ptr: *mut c_void) -> Result<Self, HRESULT> {
        LIVE_BLOCK_MAPS.pin(ptr).map(Self).ok_or(E_INVALIDARG)
    }

    pub(super) unsafe fn live(&self, ptr: *mut c_void) -> bool {
        LIVE_BLOCK_MAPS.pin(ptr).is_some_and(|map| Arc::ptr_eq(&map, &self.0))
    }

    pub(super) unsafe fn claim_cache(&self, ptr: *mut c_void) -> Result<(), HRESULT> {
        // A second allocator would reuse the first cache's free pages and
        // overwrite its continuation tables under an unrelated I/O lock.
        if self.0.cache_claimed.swap(true, Ordering::AcqRel) {
            return Err(MF_E_INVALIDREQUEST);
        }
        if LIVE_BLOCK_MAPS.add_ref_pinned(ptr, &self.0) == 0 {
            self.0.cache_claimed.store(false, Ordering::Release);
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    pub(super) unsafe fn release_cache(&self, ptr: *mut c_void) {
        self.0.cache_claimed.store(false, Ordering::Release);
        self.release_pinned(ptr);
    }

    pub(super) fn is_open(&self) -> bool {
        self.0
            .meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lifecycle
            == MapLifecycle::Open
    }

    pub(super) fn can_write(&self) -> bool {
        self.0.can_write
    }

    pub(super) unsafe fn load(&self, index: u32) -> Result<*mut c_void, HRESULT> {
        load_block_for_async(&self.0, index, true).map(OwnedFileBuffer::into_raw)
    }

    pub(super) unsafe fn flush(&self) -> Result<(), HRESULT> {
        self.0.flush_dirty_blocks()
    }

    pub(super) unsafe fn close(&self) {
        self.0.close_now();
    }

    pub(super) unsafe fn release_pinned(&self, ptr: *mut c_void) {
        LIVE_BLOCK_MAPS.release_pinned(ptr, &self.0);
    }
}

static LIVE_FILE_BUFFERS: LazyLock<PrivateComTable<FileBufferState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_FILE_BUFFERS));
static LIVE_GET_BLOCK_JOBS: LazyLock<PrivateComTable<GetBlockJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_JOBS));
static LIVE_FLUSH_JOBS: LazyLock<PrivateComTable<FlushJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_JOBS));

// ============================================================================
// Checked Guest Memory, Callback Reentry Validation & VFS Path Helpers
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
fn io_error_to_hr(e: &std::io::Error) -> HRESULT {
    let code = e
        .raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_GEN_FAILURE);
    hresult_from_win32(code)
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

pub(super) fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_SCHEME_PLUGINS.overlaps_any(addr, len)
        || LIVE_BLOCK_MAPS.overlaps_any(addr, len)
        || LIVE_FILE_BUFFERS.overlaps_any(addr, len)
        || LIVE_GET_BLOCK_JOBS.overlaps_any(addr, len)
        || LIVE_FLUSH_JOBS.overlaps_any(addr, len)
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
fn writable_guest_span(addr: usize, len: usize) -> bool {
    addr != 0
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    writable_guest_span(ptr as usize, size_of::<T>())
}

#[inline]
unsafe fn capture_out<T>(ptr: *mut T) -> Result<OutputSpan, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    OutputSpan::capture(ptr as usize, size_of::<T>(), writable_guest_span).ok_or(E_POINTER)
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable(ptr) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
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

pub(super) unsafe fn is_own_non_callback_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_SCHEME_PLUGINS.contains(addr)
        || LIVE_BLOCK_MAPS.contains(addr)
        || LIVE_FILE_BUFFERS.contains(addr)
        || LIVE_GET_BLOCK_JOBS.contains(addr)
        || LIVE_FLUSH_JOBS.contains(addr)
        || is_live_native_result(obj)
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == file_scheme_vtable()
            || vt == block_map_vtable()
            || vt == file_buffer_vtable()
            || vt == get_block_job_vtable()
            || vt == flush_job_vtable()
        {
            return true;
        }
    }
    false
}

/// Validates `IMFAsyncCallback` slots `[1..=4]` (`AddRef`, `Release`,
/// `GetParameters`, `Invoke`) and rejects our own non-callback COM objects.
unsafe fn validate_async_callback(
    callback: *mut c_void,
    null_hr: HRESULT,
) -> Result<(), HRESULT> {
    if callback.is_null() {
        return Err(null_hr);
    }
    for slot in [1usize, 2, 3, 4] {
        validated_com_method(callback, slot)?;
    }
    if is_own_non_callback_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

unsafe fn validate_optional_unknown(obj: *mut c_void) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Ok(());
    }
    validated_com_method(obj, 1)?;
    validated_com_method(obj, 2)?;
    Ok(())
}

/// Safe `Release` for an external/guest COM object that re-validates slot 2
/// before dispatching so a guest that corrupted its vtable during reentry
/// cannot hijack control flow on cleanup.
unsafe fn safe_release_guest_com(ptr: *mut c_void) {
    if !ptr.is_null() {
        if let Ok(release_fn) = validated_com_method(ptr, 2) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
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

/// Validates and canonicalizes a guest local VFS path, rejecting UNC shares,
/// NT/Win32 device namespaces, volume GUIDs, alternate streams, DOS-link
/// redirects outside local drives, and unmounted/host-private paths.
fn enforce_guest_local_vfs_path(
    candidate: &str,
    require_explicit_drive: bool,
    remote_hr: HRESULT,
) -> Result<String, HRESULT> {
    if candidate.is_empty() || is_remote_or_device_path(candidate) {
        return Err(remote_hr);
    }
    if require_explicit_drive && !is_local_drive_path(candidate) {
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

// ============================================================================
// Part 1: MFCreateFileSchemePlugin (CFileSchemePlugin -> IMFSchemeHandler)
// ============================================================================

struct FileSchemeState {
    _id: u64,
}

impl FileSchemeState {
    fn new() -> Self {
        Self {
            _id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// Convert a guest URL string to a strictly local guest-VFS wide path.
/// Mirrors retail `CFileSchemePlugin::BeginCreateObject` calling
/// `MFCreatePathFromURL` while enforcing zero network / UNC / device access.
unsafe fn resolve_local_file_url_str(url: &str) -> Result<Vec<u16>, HRESULT> {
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
    // Reject remote authorities such as `file://remote.invalid/share/foo`,
    // `file:////server/share/foo`, and `file://localhost//server/share/foo`
    // while allowing `file:///C:/...`, `file://localhost/C:/...`,
    // `file://C:/...`, `file:/C:/...`, and `file:C:\...`.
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

    let url_z = encode_wide_z(url);
    let mut path_ptr: *mut u16 = null_mut();
    let hr = MFCreatePathFromURL(url_z.as_ptr(), &mut path_ptr);
    if hr < 0 {
        return Err(hr);
    }
    if path_ptr.is_null() {
        return Err(E_UNEXPECTED);
    }
    let path_str = read_guest_wide(path_ptr, MAX_PATH_CHARS);
    CoTaskMemFree(path_ptr.cast());
    let path_str = path_str?;
    let resolved = enforce_guest_local_vfs_path(&path_str, true, MF_E_UNSUPPORTED_SCHEME)?;
    Ok(encode_wide_z(&resolved))
}

unsafe extern "win64" fn file_scheme_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    LIVE_SCHEME_PLUGINS.query_interface(this, riid, ppv, &[IID_IMF_SCHEME_HANDLER], writable_guest)
}

unsafe extern "win64" fn file_scheme_add_ref(this: *mut c_void) -> u32 {
    LIVE_SCHEME_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn file_scheme_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SCHEME_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn file_scheme_begin_create_object(
    this: *mut c_void,
    pwsz_url: *const u16,
    dw_flags: u32,
    p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(_pin) = LIVE_SCHEME_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    let out_cookie = if pp_cancel_cookie.is_null() {
        None
    } else {
        match capture_out(pp_cancel_cookie) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    if !pp_cancel_cookie.is_null() {
        let cookie_addr = pp_cancel_cookie as usize;
        let cookie_len = size_of::<*mut c_void>();
        if (!p_callback.is_null()
            && spans_overlap(cookie_addr, cookie_len, p_callback as usize, size_of::<usize>()))
            || (!punk_state.is_null()
                && spans_overlap(cookie_addr, cookie_len, punk_state as usize, size_of::<usize>()))
            || (!p_props.is_null()
                && spans_overlap(cookie_addr, cookie_len, p_props as usize, size_of::<usize>()))
        {
            return E_INVALIDARG;
        }
    }
    if pwsz_url.is_null() || p_callback.is_null() {
        if let Some(ref out) = out_cookie {
            let _ = out.publish(None, || pp_cancel_cookie.write_unaligned(null_mut()));
        }
        return E_POINTER;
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
    let url = match read_guest_wide(pwsz_url, MAX_URL_CHARS) {
        Ok(u) => u,
        Err(hr) => {
            if let Some(ref out) = out_cookie {
                let _ = out.publish(None, || pp_cancel_cookie.write_unaligned(null_mut()));
            }
            return hr;
        }
    };
    if !pp_cancel_cookie.is_null() {
        let url_bytes = url
            .encode_utf16()
            .count()
            .saturating_add(1)
            .saturating_mul(size_of::<u16>());
        if spans_overlap(
            pp_cancel_cookie as usize,
            size_of::<*mut c_void>(),
            pwsz_url as usize,
            url_bytes,
        ) {
            return E_INVALIDARG;
        }
    }
    if let Some(ref out) = out_cookie {
        if !out.publish(None, || pp_cancel_cookie.write_unaligned(null_mut())) {
            return E_POINTER;
        }
    }
    let path_z = match resolve_local_file_url_str(&url) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    // Callback AddRef may release the caller's last handler reference. Keep
    // its header alive until validation, then use only the captured arguments.
    if LIVE_SCHEME_PLUGINS.add_ref_pinned(this, &_pin) == 0 {
        return E_INVALIDARG;
    }
    let targets = retain_targets(p_callback, punk_state);
    let live = LIVE_SCHEME_PLUGINS.pin(this).is_some_and(|current| Arc::ptr_eq(&current, &_pin));
    LIVE_SCHEME_PLUGINS.release_pinned(this, &_pin);
    let (cb_ref, state_ref) = match targets {
        Ok(pair) if live => pair,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };

    // Retail mfcore.dll 0x18025de83..dead:
    //   MF_RESOLUTION_WRITE (0x20000) -> MF_ACCESSMODE_READWRITE (3)
    //   otherwise                     -> MF_ACCESSMODE_READ (1)
    let access_mode = if (dw_flags & MF_RESOLUTION_WRITE) != 0 {
        MF_ACCESSMODE_READWRITE
    } else {
        MF_ACCESSMODE_READ
    };

    let mut cookie_local: *mut c_void = null_mut();
    let cookie_arg = if out_cookie.is_none() {
        null_mut()
    } else {
        &mut cookie_local as *mut *mut c_void
    };
    let state_ptr = state_ref.as_deref().map_or(null_mut(), GuestComRef::as_ptr);

    let hr = MFBeginCreateFile(
        access_mode,
        MF_OPENMODE_FAIL_IF_NOT_EXIST,
        MF_FILEFLAGS_ALLOW_WRITE_SHARING,
        path_z.as_ptr(),
        cb_ref.as_ptr(),
        state_ptr,
        cookie_arg,
    );

    // Release our temporary callback/state pins BEFORE writing guest output
    // so we revalidate `pp_cancel_cookie` after ALL guest reentry has settled.
    drop(state_ref);
    drop(cb_ref);

    if hr < 0 {
        if !cookie_local.is_null() {
            let _ = MFCancelCreateFile(cookie_local);
            safe_release_guest_com(cookie_local);
        }
        return hr;
    }

    if let Some(ref out) = out_cookie {
        if !out.publish(None, || pp_cancel_cookie.write_unaligned(cookie_local)) {
            if !cookie_local.is_null() {
                let _ = MFCancelCreateFile(cookie_local);
                safe_release_guest_com(cookie_local);
            }
            return E_POINTER;
        }
    }
    S_OK
}

unsafe extern "win64" fn file_scheme_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(_pin) = LIVE_SCHEME_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    let Ok(out_type) = capture_out(p_object_type) else {
        return E_POINTER;
    };
    let Ok(out_obj) = capture_out(pp_object) else {
        return E_POINTER;
    };
    if spans_overlap(
        p_object_type as usize,
        size_of::<u32>(),
        pp_object as usize,
        size_of::<*mut c_void>(),
    ) || (!p_result.is_null()
        && (spans_overlap(
            p_object_type as usize,
            size_of::<u32>(),
            p_result as usize,
            size_of::<usize>(),
        ) || spans_overlap(
            pp_object as usize,
            size_of::<*mut c_void>(),
            p_result as usize,
            size_of::<usize>(),
        )))
    {
        return E_INVALIDARG;
    }
    if !out_obj.publish(None, || pp_object.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let Some(pinned_result) = pin_native_result(p_result) else {
        return MF_E_UNEXPECTED;
    };

    let mut obj_local: *mut c_void = null_mut();
    let hr = MFEndCreateFile(pinned_result.as_ptr(), &mut obj_local);
    drop(pinned_result);
    if hr < 0 {
        return hr;
    }

    // Revalidate both guest outputs atomically before publishing ownership.
    if !out_type.publish(Some(&out_obj), || {
        p_object_type.write_unaligned(MF_OBJECT_BYTESTREAM);
        pp_object.write_unaligned(obj_local);
    }) {
        safe_release_guest_com(obj_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn file_scheme_cancel_object_creation(
    this: *mut c_void,
    p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(_pin) = LIVE_SCHEME_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_cancel_cookie.is_null() {
        return E_POINTER;
    }
    let Some(pinned_cookie) = pin_native_result(p_cancel_cookie) else {
        return MF_E_UNEXPECTED;
    };
    MFCancelCreateFile(pinned_cookie.as_ptr())
}

fn file_scheme_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            file_scheme_qi as *const () as usize,
            file_scheme_add_ref as *const () as usize,
            file_scheme_release as *const () as usize,
            file_scheme_begin_create_object as *const () as usize,
            file_scheme_end_create_object as *const () as usize,
            file_scheme_cancel_object_creation as *const () as usize,
        ]
    })
}

/// `HRESULT WINAPI MFCreateFileSchemePlugin(REFIID riid, void **ppvHandler)`
pub unsafe extern "win64" fn MFCreateFileSchemePlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_INVALIDARG;
    }
    let Ok(out_handler) = capture_out(ppv_handler) else {
        return E_POINTER;
    };
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            let _ = out_handler.publish(None, || ppv_handler.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_handler.publish(None, || ppv_handler.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    if iid != IID_IUnknown && iid != IID_IMF_SCHEME_HANDLER {
        return E_NOINTERFACE;
    }
    let raw = match LIVE_SCHEME_PLUGINS.alloc(file_scheme_vtable(), Arc::new(FileSchemeState::new()))
    {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !out_handler.publish(None, || ppv_handler.write_unaligned(raw)) {
        let _ = LIVE_SCHEME_PLUGINS.revoke(raw);
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// Part 2: MFCreateFileBlockMap (NET::CFileBlockMap + CFileBuffer)
// ============================================================================

/// Stable heap-allocated block buffer shared between `CFileBlockMap` and live
/// `IMFMediaBuffer` (`CFileBuffer`) wrappers. Uses `UnsafeCell<u8>` so guest
/// writes through `IMFMediaBuffer::Lock` never alias Rust `&[u8]` references.
struct BlockData {
    bytes: Box<[UnsafeCell<u8>]>,
    len: u32,
}

unsafe impl Send for BlockData {}
unsafe impl Sync for BlockData {}

impl BlockData {
    fn new_zeroed(len: u32) -> Result<Self, HRESULT> {
        let size = len as usize;
        let mut vec = Vec::new();
        vec.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
        vec.resize_with(size, || UnsafeCell::new(0u8));
        Ok(Self {
            bytes: vec.into_boxed_slice(),
            len,
        })
    }

    #[inline]
    fn as_mut_ptr(&self) -> *mut u8 {
        self.bytes.as_ptr().cast::<u8>().cast_mut()
    }

    #[inline]
    unsafe fn snapshot(&self) -> Result<Vec<u8>, HRESULT> {
        let size = self.len as usize;
        let mut out = Vec::new();
        out.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
        out.resize(size, 0);
        std::ptr::copy_nonoverlapping(self.as_mut_ptr(), out.as_mut_ptr(), size);
        Ok(out)
    }

    #[inline]
    unsafe fn load_from(&self, src: &[u8]) {
        let n = src.len().min(self.len as usize);
        if n > 0 {
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.as_mut_ptr(), n);
        }
        let tail = (self.len as usize).saturating_sub(n);
        if tail > 0 {
            std::ptr::write_bytes(self.as_mut_ptr().add(n), 0, tail);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MapLifecycle {
    Open,
    Closing,
    Closed,
}

struct BlockEntry {
    data: Arc<BlockData>,
    active_buffers: usize,
    loaded: bool,
    dirty_gen: u64,
    flushed_gen: u64,
    writeback_in_flight: usize,
}

impl BlockEntry {
    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty_gen > self.flushed_gen
    }
}

struct BlockMapMeta {
    lifecycle: MapLifecycle,
    block_count: u32,
    physical_size: u64,
    trimming_from: Option<u32>,
    blocks: HashMap<u32, BlockEntry>,
    mapped_bytes: usize,
}

struct IoHandleState {
    file: Option<Arc<FileObj>>,
    closing: bool,
    active_ops: usize,
}

/// Lock hierarchy (strictly acyclic, never held across guest callbacks):
///   `io_op` -> `meta` -> `io`
struct FileBlockMapState {
    owner_id: u64,
    cache_claimed: AtomicBool,
    block_size: u32,
    can_read: bool,
    can_write: bool,
    io_op: Mutex<()>,
    meta: Mutex<BlockMapMeta>,
    meta_cv: Condvar,
    io: Mutex<IoHandleState>,
    io_cv: Condvar,
}

/// Operation pin keeping the backing `FileObj` alive and preventing `close_now`
/// from dropping the OS fd / share lease while an I/O syscall is in flight.
struct FileIoPin<'a> {
    state: &'a FileBlockMapState,
    file: Arc<FileObj>,
}

impl Drop for FileIoPin<'_> {
    fn drop(&mut self) {
        let mut st = self.state.io.lock().unwrap_or_else(|e| e.into_inner());
        st.active_ops = st.active_ops.saturating_sub(1);
        if st.active_ops == 0 {
            self.state.io_cv.notify_all();
        }
    }
}

struct TrimGuard<'a> {
    state: &'a FileBlockMapState,
    active: bool,
}

impl Drop for TrimGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut meta = self.state.meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.trimming_from = None;
            self.state.meta_cv.notify_all();
        }
    }
}

impl FileBlockMapState {
    fn pin_io(&self) -> Result<FileIoPin<'_>, HRESULT> {
        let mut st = self.io.lock().unwrap_or_else(|e| e.into_inner());
        if st.closing {
            return Err(MF_E_SHUTDOWN);
        }
        let file = st.file.clone().ok_or(MF_E_SHUTDOWN)?;
        st.active_ops += 1;
        Ok(FileIoPin { state: self, file })
    }

    fn checked_block_range(&self, index: u32) -> Result<(u64, u64), HRESULT> {
        let offset = u64::from(index)
            .checked_mul(u64::from(self.block_size))
            .ok_or(E_UNEXPECTED)?;
        let end = offset
            .checked_add(u64::from(self.block_size))
            .ok_or(E_UNEXPECTED)?;
        if end > MAX_FILE_BYTES || i64::try_from(end).is_err() {
            return Err(E_UNEXPECTED);
        }
        Ok((offset, end))
    }

    fn write_block_with_pin(
        &self,
        pin: &FileIoPin<'_>,
        index: u32,
        bytes: &[u8],
    ) -> Result<u64, HRESULT> {
        if !self.can_write {
            return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
        }
        if bytes.len() != self.block_size as usize {
            return Err(E_UNEXPECTED);
        }
        let (offset, end) = self.checked_block_range(index)?;
        let file = pin.file.file();
        let mut total = 0usize;
        while total < bytes.len() {
            match file.write_at(&bytes[total..], offset + total as u64) {
                Ok(0) => return Err(E_FAIL),
                Ok(n) => total += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error_to_hr(&e)),
            }
        }
        Ok(end)
    }

    fn read_block_from_file(&self, index: u32) -> Result<Vec<u8>, HRESULT> {
        if !self.can_read {
            return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
        }
        let (offset, _) = self.checked_block_range(index)?;
        let size = self.block_size as usize;
        let mut buf = Vec::new();
        buf.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
        buf.resize(size, 0u8);

        let pin = self.pin_io()?;
        let file = pin.file.file();
        let mut total = 0usize;
        while total < size {
            match file.read_at(&mut buf[total..], offset + total as u64) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error_to_hr(&e)),
            }
        }
        Ok(buf)
    }

    /// Flush all dirty mapped blocks and sync file buffers under `io_op`.
    /// Never holds `meta` while performing disk I/O, and updates `flushed_gen`
    /// per-block only after each write succeeds so failures never lose dirty
    /// state for remaining blocks or concurrent re-commits.
    unsafe fn flush_dirty_blocks_locked(
        &self,
        _io_op: &MutexGuard<'_, ()>,
        allow_closing: bool,
    ) -> Result<(), HRESULT> {
        let dirty_list = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.lifecycle == MapLifecycle::Closed
                || (!allow_closing && meta.lifecycle == MapLifecycle::Closing)
            {
                return Err(MF_E_SHUTDOWN);
            }
            let mut list: Vec<(u32, u64, Arc<BlockData>)> = Vec::new();
            for (&idx, entry) in meta.blocks.iter() {
                if idx < meta.block_count && entry.is_dirty() {
                    list.push((idx, entry.dirty_gen, Arc::clone(&entry.data)));
                }
            }
            list
        };

        let pin = self.pin_io()?;
        if !self.can_write {
            if allow_closing && dirty_list.is_empty() {
                return Ok(());
            }
            return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
        }

        for (idx, target_gen, data) in dirty_list {
            let snap = data.snapshot()?;
            let end = self.write_block_with_pin(&pin, idx, &snap)?;
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = meta.blocks.get_mut(&idx) {
                if Arc::ptr_eq(&entry.data, &data) && target_gen > entry.flushed_gen {
                    entry.flushed_gen = target_gen;
                }
            }
            if end > meta.physical_size {
                meta.physical_size = end;
            }
        }

        // Recompute target physical size under `io_op` (no TrimEndingBlocks can
        // race while `io_op` is held).
        let target_bytes = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            let target = u64::from(meta.block_count)
                .checked_mul(u64::from(self.block_size))
                .ok_or(E_UNEXPECTED)?;
            if target > MAX_FILE_BYTES {
                return Err(E_UNEXPECTED);
            }
            if meta.physical_size < target {
                Some(target)
            } else {
                None
            }
        };

        if let Some(target) = target_bytes {
            pin.file
                .file()
                .set_len(target)
                .map_err(|e| io_error_to_hr(&e))?;
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if target > meta.physical_size {
                meta.physical_size = target;
            }
        }

        flush_regular_file(&pin.file, false).map_err(hresult_from_win32)?;
        Ok(())
    }

    unsafe fn flush_dirty_blocks(&self) -> Result<(), HRESULT> {
        let io_op = self.io_op.lock().unwrap_or_else(|e| e.into_inner());
        self.flush_dirty_blocks_locked(&io_op, false)
    }

    unsafe fn close_now(&self) {
        let io_op = self.io_op.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.lifecycle != MapLifecycle::Open {
                return;
            }
            meta.lifecycle = MapLifecycle::Closing;
            self.meta_cv.notify_all();
        }
        let _ = self.flush_dirty_blocks_locked(&io_op, true);
        {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.lifecycle = MapLifecycle::Closed;
            let before = meta.blocks.len();
            meta.blocks
                .retain(|_, entry| entry.active_buffers > 0 || entry.writeback_in_flight > 0);
            let removed = before - meta.blocks.len();
            meta.mapped_bytes = meta
                .mapped_bytes
                .saturating_sub(removed.saturating_mul(self.block_size as usize));
            self.meta_cv.notify_all();
        }
        let file = {
            let mut st = self.io.lock().unwrap_or_else(|e| e.into_inner());
            st.closing = true;
            while st.active_ops > 0 {
                st = self.io_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            st.file.take()
        };
        drop(io_op);
        drop(file);
    }

    /// Releases one active `CFileBuffer` reference on `index`. If this was the
    /// last buffer and the block is dirty, keeps the entry resident in
    /// `meta.blocks` with `writeback_in_flight > 0` until the serialized write
    /// completes so neither `BeginGetBlock`, `TrimEndingBlocks`, nor `Close`
    /// can observe stale disk contents or race the file length.
    unsafe fn on_buffer_released(&self, index: u32, data: &Arc<BlockData>) {
        let needs_writeback = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            let writable = self.can_write && meta.lifecycle != MapLifecycle::Closed
                && index < meta.block_count;
            let Some(entry) = meta.blocks.get_mut(&index) else {
                return;
            };
            if !Arc::ptr_eq(&entry.data, data) {
                return;
            }
            entry.active_buffers = entry.active_buffers.saturating_sub(1);
            if entry.active_buffers > 0 {
                return;
            }
            if writable && entry.is_dirty() {
                entry.writeback_in_flight += 1;
                true
            } else {
                if entry.writeback_in_flight == 0 {
                    meta.blocks.remove(&index);
                    meta.mapped_bytes = meta
                        .mapped_bytes
                        .saturating_sub(self.block_size as usize);
                }
                false
            }
        };

        if !needs_writeback {
            return;
        }

        let _io_op = self.io_op.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot_req = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.lifecycle != MapLifecycle::Closed && index < meta.block_count {
                meta.blocks.get(&index).and_then(|entry| {
                    if Arc::ptr_eq(&entry.data, data) && entry.is_dirty() {
                        Some(entry.dirty_gen)
                    } else {
                        None
                    }
                })
            } else {
                None
            }
        };

        let write_result = if let Some(target_gen) = snapshot_req {
            match (data.snapshot(), self.pin_io()) {
                (Ok(snap), Ok(pin)) => self
                    .write_block_with_pin(&pin, index, &snap)
                    .ok()
                    .map(|end| (target_gen, end)),
                _ => None,
            }
        } else {
            None
        };

        let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((target_gen, end)) = write_result {
            if let Some(entry) = meta.blocks.get_mut(&index) {
                if Arc::ptr_eq(&entry.data, data) && target_gen > entry.flushed_gen {
                    entry.flushed_gen = target_gen;
                }
            }
            if end > meta.physical_size {
                meta.physical_size = end;
            }
        }
        let should_evict = if let Some(entry) = meta.blocks.get_mut(&index) {
            if Arc::ptr_eq(&entry.data, data) {
                entry.writeback_in_flight = entry.writeback_in_flight.saturating_sub(1);
                entry.active_buffers == 0
                    && entry.writeback_in_flight == 0
                    && (!entry.is_dirty() || meta.lifecycle == MapLifecycle::Closed)
            } else {
                false
            }
        } else {
            false
        };
        if should_evict {
            meta.blocks.remove(&index);
            meta.mapped_bytes = meta
                .mapped_bytes
                .saturating_sub(self.block_size as usize);
        }
    }
}

impl Drop for FileBlockMapState {
    fn drop(&mut self) {
        unsafe {
            self.close_now();
        }
    }
}

// ============================================================================
// CFileBuffer (IMFMediaBuffer, 8 vtable slots)
// ============================================================================

struct FileBufferState {
    map: Arc<FileBlockMapState>,
    index: u32,
    data: Arc<BlockData>,
    registered: AtomicBool,
}

impl Drop for FileBufferState {
    fn drop(&mut self) {
        if self.registered.load(Ordering::Acquire) {
            unsafe {
                self.map.on_buffer_released(self.index, &self.data);
            }
        }
    }
}

/// Internal RAII owner for an unpublished `CFileBuffer` allocation.
struct OwnedFileBuffer {
    ptr: *mut c_void,
    state: Option<Arc<FileBufferState>>,
}

unsafe impl Send for OwnedFileBuffer {}
unsafe impl Sync for OwnedFileBuffer {}

impl OwnedFileBuffer {
    fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    fn arm(&self) {
        if let Some(ref state) = self.state {
            state.registered.store(true, Ordering::Release);
        }
    }

    fn disarm(&self) {
        if let Some(ref state) = self.state {
            state.registered.store(false, Ordering::Release);
        }
    }

    fn into_raw(mut self) -> *mut c_void {
        let p = self.ptr;
        self.ptr = null_mut();
        let _ = self.state.take();
        p
    }
}

impl Drop for OwnedFileBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            if let Some(state) = self.state.take() {
                unsafe {
                    LIVE_FILE_BUFFERS.release_pinned(self.ptr, &state);
                }
            }
        }
    }
}

fn alloc_file_buffer_unregistered(
    map: Arc<FileBlockMapState>,
    index: u32,
    data: Arc<BlockData>,
) -> Result<OwnedFileBuffer, HRESULT> {
    let state = Arc::new(FileBufferState {
        map,
        index,
        data,
        registered: AtomicBool::new(false),
    });
    let raw = LIVE_FILE_BUFFERS.alloc(file_buffer_vtable(), Arc::clone(&state))?;
    Ok(OwnedFileBuffer {
        ptr: raw,
        state: Some(state),
    })
}

unsafe extern "win64" fn file_buffer_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_FILE_BUFFERS.query_interface(this, riid, ppv, &[IID_IMFMediaBuffer], writable_guest)
}

unsafe extern "win64" fn file_buffer_add_ref(this: *mut c_void) -> u32 {
    LIVE_FILE_BUFFERS.add_ref(this)
}

unsafe extern "win64" fn file_buffer_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_FILE_BUFFERS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn file_buffer_lock(
    this: *mut c_void,
    ppb_buffer: *mut *mut u8,
    pcb_max_length: *mut u32,
    pcb_current_length: *mut u32,
) -> HRESULT {
    let Some(obj) = LIVE_FILE_BUFFERS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_buf) = capture_out(ppb_buffer) else {
        return E_POINTER;
    };
    let out_max = if pcb_max_length.is_null() {
        None
    } else {
        match capture_out(pcb_max_length) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let out_cur = if pcb_current_length.is_null() {
        None
    } else {
        match capture_out(pcb_current_length) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let ptr_addr = ppb_buffer as usize;
    if (!pcb_max_length.is_null()
        && spans_overlap(
            ptr_addr,
            size_of::<*mut u8>(),
            pcb_max_length as usize,
            size_of::<u32>(),
        ))
        || (!pcb_current_length.is_null()
            && spans_overlap(
                ptr_addr,
                size_of::<*mut u8>(),
                pcb_current_length as usize,
                size_of::<u32>(),
            ))
        || (!pcb_max_length.is_null()
            && !pcb_current_length.is_null()
            && spans_overlap(
                pcb_max_length as usize,
                size_of::<u32>(),
                pcb_current_length as usize,
                size_of::<u32>(),
            ))
    {
        return E_INVALIDARG;
    }
    match (out_max.as_ref(), out_cur.as_ref()) {
        (Some(m), Some(c)) => {
            if !m.publish(Some(c), || {
                pcb_max_length.write_unaligned(obj.data.len);
                pcb_current_length.write_unaligned(obj.data.len);
            }) {
                return E_POINTER;
            }
            if !out_buf.publish(None, || ppb_buffer.write_unaligned(obj.data.as_mut_ptr())) {
                return E_POINTER;
            }
        }
        (Some(m), None) => {
            if !out_buf.publish(Some(m), || {
                ppb_buffer.write_unaligned(obj.data.as_mut_ptr());
                pcb_max_length.write_unaligned(obj.data.len);
            }) {
                return E_POINTER;
            }
        }
        (None, Some(c)) => {
            if !out_buf.publish(Some(c), || {
                ppb_buffer.write_unaligned(obj.data.as_mut_ptr());
                pcb_current_length.write_unaligned(obj.data.len);
            }) {
                return E_POINTER;
            }
        }
        (None, None) => {
            if !out_buf.publish(None, || ppb_buffer.write_unaligned(obj.data.as_mut_ptr())) {
                return E_POINTER;
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn file_buffer_unlock(this: *mut c_void) -> HRESULT {
    if LIVE_FILE_BUFFERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn file_buffer_get_length(
    this: *mut c_void,
    pcb_length: *mut u32,
) -> HRESULT {
    let Some(obj) = LIVE_FILE_BUFFERS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_len) = capture_out(pcb_length) else {
        return E_POINTER;
    };
    if !out_len.publish(None, || pcb_length.write_unaligned(obj.data.len)) {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn file_buffer_set_current_length(
    this: *mut c_void,
    _cb_current_length: u32,
) -> HRESULT {
    if LIVE_FILE_BUFFERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    // Retail mfnetcore.dll 0x100ae36f: fixed block buffer rejects SetCurrentLength.
    E_NOTIMPL
}

fn file_buffer_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            file_buffer_qi as *const () as usize,
            file_buffer_add_ref as *const () as usize,
            file_buffer_release as *const () as usize,
            file_buffer_lock as *const () as usize,
            file_buffer_unlock as *const () as usize,
            file_buffer_get_length as *const () as usize,
            file_buffer_set_current_length as *const () as usize,
            file_buffer_get_length as *const () as usize,
        ]
    })
}

// ============================================================================
// Async Workers & Completion Payloads for BeginGetBlock / BeginFlush
// ============================================================================

struct GetBlockCompletion {
    owner_id: u64,
    output: Mutex<Option<Result<OwnedFileBuffer, HRESULT>>>,
}

struct FlushCompletion {
    owner_id: u64,
    output: Mutex<Option<HRESULT>>,
}

struct GetBlockJob {
    map: Arc<FileBlockMapState>,
    index: u32,
    load_contents: bool,
    callback: GuestComRef,
    state: Option<Arc<GuestComRef>>,
    _permit: PendingAsyncPermit,
}

struct FlushJob {
    map: Arc<FileBlockMapState>,
    callback: GuestComRef,
    state: Option<Arc<GuestComRef>>,
    _permit: PendingAsyncPermit,
}

unsafe fn load_block_for_async(
    map: &Arc<FileBlockMapState>,
    index: u32,
    load_contents: bool,
) -> Result<OwnedFileBuffer, HRESULT> {
    // Fast path: already resident and loaded, or unloaded (`!load_contents`)
    // where no disk read is requested. Unloaded mapping of an existing disk
    // block (`offset < physical_size`) must keep `loaded = false` so a later
    // `GetBlock(idx, 1)` or `BeginGetBlock(idx, 1)` does not observe zeroes.
    {
        let mut meta = map.meta.lock().unwrap_or_else(|e| e.into_inner());
        while meta.trimming_from.is_some_and(|t| index >= t)
            && meta.lifecycle == MapLifecycle::Open
        {
            meta = map.meta_cv.wait(meta).unwrap_or_else(|e| e.into_inner());
        }
        if meta.lifecycle != MapLifecycle::Open {
            return Err(MF_E_INVALIDREQUEST);
        }
        if index >= meta.block_count {
            return Err(MF_E_INVALIDINDEX);
        }
        if let Some(entry) = meta.blocks.get(&index) {
            if entry.loaded || !load_contents {
                let data = Arc::clone(&entry.data);
                let owned = alloc_file_buffer_unregistered(Arc::clone(map), index, data)?;
                meta.blocks.get_mut(&index).unwrap().active_buffers += 1;
                owned.arm();
                return Ok(owned);
            }
        } else if !load_contents {
            let offset = u64::from(index)
                .checked_mul(u64::from(map.block_size))
                .ok_or(E_UNEXPECTED)?;
            if meta.blocks.len() >= MAX_MAPPED_BLOCKS
                || meta.mapped_bytes.saturating_add(map.block_size as usize)
                    > MAX_TOTAL_MAPPED_BYTES
            {
                return Err(E_OUTOFMEMORY);
            }
            let block_data = Arc::new(BlockData::new_zeroed(map.block_size)?);
            let owned =
                alloc_file_buffer_unregistered(Arc::clone(map), index, Arc::clone(&block_data))?;
            let loaded = offset >= meta.physical_size;
            meta.mapped_bytes += map.block_size as usize;
            meta.blocks.insert(
                index,
                BlockEntry {
                    data: block_data,
                    active_buffers: 1,
                    loaded,
                    dirty_gen: 0,
                    flushed_gen: 0,
                    writeback_in_flight: 0,
                },
            );
            owned.arm();
            return Ok(owned);
        }
    }

    // Slow path (`load_contents == true`, not yet resident+loaded):
    // Serialize against dirty writeback, flush, trim, and close via `io_op`
    // (strict lock hierarchy: `io_op` -> `meta` -> `io`) so a concurrent
    // writeback or trim cannot race the disk read and install stale bytes.
    let _io_op = map.io_op.lock().unwrap_or_else(|e| e.into_inner());

    let need_disk_read = {
        let mut meta = map.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return Err(MF_E_INVALIDREQUEST);
        }
        if index >= meta.block_count {
            return Err(MF_E_INVALIDINDEX);
        }
        if let Some(entry) = meta.blocks.get(&index) {
            if entry.loaded {
                let data = Arc::clone(&entry.data);
                let owned = alloc_file_buffer_unregistered(Arc::clone(map), index, data)?;
                meta.blocks.get_mut(&index).unwrap().active_buffers += 1;
                owned.arm();
                return Ok(owned);
            }
        }
        let offset = u64::from(index)
            .checked_mul(u64::from(map.block_size))
            .ok_or(E_UNEXPECTED)?;
        offset < meta.physical_size
    };

    let disk_bytes = if need_disk_read {
        Some(map.read_block_from_file(index)?)
    } else {
        None
    };

    let mut meta = map.meta.lock().unwrap_or_else(|e| e.into_inner());
    if meta.lifecycle != MapLifecycle::Open {
        return Err(MF_E_INVALIDREQUEST);
    }
    if index >= meta.block_count {
        return Err(MF_E_INVALIDINDEX);
    }
    if let Some(entry) = meta.blocks.get(&index) {
        let data = Arc::clone(&entry.data);
        let owned = alloc_file_buffer_unregistered(Arc::clone(map), index, data)?;
        let entry = meta.blocks.get_mut(&index).unwrap();
        if !entry.loaded {
            if let Some(ref bytes) = disk_bytes {
                entry.data.load_from(bytes);
            }
            entry.loaded = true;
        }
        entry.active_buffers += 1;
        owned.arm();
        Ok(owned)
    } else {
        if meta.blocks.len() >= MAX_MAPPED_BLOCKS
            || meta.mapped_bytes.saturating_add(map.block_size as usize) > MAX_TOTAL_MAPPED_BYTES
        {
            return Err(E_OUTOFMEMORY);
        }
        let block_data = Arc::new(BlockData::new_zeroed(map.block_size)?);
        if let Some(ref bytes) = disk_bytes {
            block_data.load_from(bytes);
        }
        let owned =
            alloc_file_buffer_unregistered(Arc::clone(map), index, Arc::clone(&block_data))?;
        meta.mapped_bytes += map.block_size as usize;
        meta.blocks.insert(
            index,
            BlockEntry {
                data: block_data,
                active_buffers: 1,
                loaded: true,
                dirty_gen: 0,
                flushed_gen: 0,
                writeback_in_flight: 0,
            },
        );
        owned.arm();
        Ok(owned)
    }
}

unsafe extern "win64" fn get_block_job_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_GET_BLOCK_JOBS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback], writable_guest)
}

unsafe extern "win64" fn get_block_job_add_ref(this: *mut c_void) -> u32 {
    LIVE_GET_BLOCK_JOBS.add_ref(this)
}

unsafe extern "win64" fn get_block_job_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_GET_BLOCK_JOBS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn job_get_parameters(
    this: *mut c_void,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    if LIVE_GET_BLOCK_JOBS.pin(this).is_none() && LIVE_FLUSH_JOBS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn get_block_job_invoke(
    this: *mut c_void,
    _work_result: *mut c_void,
) -> HRESULT {
    let Some(job) = LIVE_GET_BLOCK_JOBS.pin(this) else {
        return E_INVALIDARG;
    };
    if job.callback.validate().is_err() || job.state.as_ref().is_some_and(|s| s.validate().is_err()) {
        return E_POINTER;
    }
    let output = load_block_for_async(&job.map, job.index, job.load_contents);
    let status = output.as_ref().err().copied().unwrap_or(S_OK);
    let completion = GetBlockCompletion {
        owner_id: job.map.owner_id,
        output: Mutex::new(Some(output)),
    };
    dispatch_completion_callback(&job.callback, job.state.as_ref(), status, completion)
}

fn get_block_job_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            get_block_job_qi as *const () as usize,
            get_block_job_add_ref as *const () as usize,
            get_block_job_release as *const () as usize,
            job_get_parameters as *const () as usize,
            get_block_job_invoke as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn flush_job_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_FLUSH_JOBS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback], writable_guest)
}

unsafe extern "win64" fn flush_job_add_ref(this: *mut c_void) -> u32 {
    LIVE_FLUSH_JOBS.add_ref(this)
}

unsafe extern "win64" fn flush_job_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_FLUSH_JOBS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn flush_job_invoke(
    this: *mut c_void,
    _work_result: *mut c_void,
) -> HRESULT {
    let Some(job) = LIVE_FLUSH_JOBS.pin(this) else {
        return E_INVALIDARG;
    };
    if job.callback.validate().is_err() || job.state.as_ref().is_some_and(|s| s.validate().is_err()) {
        return E_POINTER;
    }
    let status = match job.map.flush_dirty_blocks() {
        Ok(()) => S_OK,
        Err(hr) => hr,
    };
    let completion = FlushCompletion {
        owner_id: job.map.owner_id,
        output: Mutex::new(Some(status)),
    };
    dispatch_completion_callback(&job.callback, job.state.as_ref(), status, completion)
}

fn flush_job_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            flush_job_qi as *const () as usize,
            flush_job_add_ref as *const () as usize,
            flush_job_release as *const () as usize,
            job_get_parameters as *const () as usize,
            flush_job_invoke as *const () as usize,
        ]
    })
}

// ============================================================================
// CFileBlockMap (IMFBlockMap, 14 vtable slots)
// ============================================================================

unsafe extern "win64" fn block_map_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_BLOCK_MAPS.query_interface(this, riid, ppv, &[IID_IMF_BLOCK_MAP], writable_guest)
}

unsafe extern "win64" fn block_map_add_ref(this: *mut c_void) -> u32 {
    LIVE_BLOCK_MAPS.add_ref(this)
}

unsafe extern "win64" fn block_map_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_BLOCK_MAPS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn block_map_get_block_count(
    this: *mut c_void,
    pc_blocks: *mut u32,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_count) = capture_out(pc_blocks) else {
        return E_POINTER;
    };
    let count = state
        .meta
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .block_count;
    if !out_count.publish(None, || pc_blocks.write_unaligned(count)) {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn block_map_get_block_size(
    this: *mut c_void,
    pcb_block_size: *mut u32,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_size) = capture_out(pcb_block_size) else {
        return E_POINTER;
    };
    if !out_size.publish(None, || pcb_block_size.write_unaligned(state.block_size)) {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn block_map_create_block(
    this: *mut c_void,
    pdw_block_index: *mut u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let out_buf = if pp_buffer.is_null() {
        None
    } else {
        match capture_out(pp_buffer) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let out_idx = match capture_out(pdw_block_index) {
        Ok(s) => s,
        Err(hr) => {
            if let Some(ref b) = out_buf {
                let _ = b.publish(None, || pp_buffer.write_unaligned(null_mut()));
            }
            return hr;
        }
    };
    if !pp_buffer.is_null()
        && spans_overlap(
            pdw_block_index as usize,
            size_of::<u32>(),
            pp_buffer as usize,
            size_of::<*mut c_void>(),
        )
    {
        return E_INVALIDARG;
    }
    if !out_idx.publish(out_buf.as_ref(), || {
        pdw_block_index.write_unaligned(0);
        if !pp_buffer.is_null() {
            pp_buffer.write_unaligned(null_mut());
        }
    }) {
        return E_POINTER;
    }

    let want_buffer = out_buf.is_some();

    let mut meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
    while meta.trimming_from.is_some() && meta.lifecycle == MapLifecycle::Open {
        meta = state.meta_cv.wait(meta).unwrap_or_else(|e| e.into_inner());
    }
    if meta.lifecycle != MapLifecycle::Open {
        return MF_E_INVALIDREQUEST;
    }
    if !state.can_write {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    let next_index = meta.block_count;
    let Some(new_count) = next_index.checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    let Some(new_bytes) = u64::from(new_count).checked_mul(u64::from(state.block_size)) else {
        return E_OUTOFMEMORY;
    };
    if new_bytes > MAX_FILE_BYTES {
        return E_OUTOFMEMORY;
    }

    if want_buffer {
        if meta.blocks.len() >= MAX_MAPPED_BLOCKS
            || meta.mapped_bytes.saturating_add(state.block_size as usize) > MAX_TOTAL_MAPPED_BYTES
        {
            return E_OUTOFMEMORY;
        }
        let data = match BlockData::new_zeroed(state.block_size) {
            Ok(d) => Arc::new(d),
            Err(hr) => return hr,
        };
        let owned =
            match alloc_file_buffer_unregistered(Arc::clone(&state), next_index, Arc::clone(&data))
            {
                Ok(o) => o,
                Err(hr) => return hr,
            };
        meta.mapped_bytes += state.block_size as usize;
        meta.blocks.insert(
            next_index,
            BlockEntry {
                data,
                active_buffers: 1,
                loaded: true,
                dirty_gen: 0,
                flushed_gen: 0,
                writeback_in_flight: 0,
            },
        );
        meta.block_count = new_count;
        owned.arm();
        if !out_idx.publish(out_buf.as_ref(), || {
            pdw_block_index.write_unaligned(next_index);
            pp_buffer.write_unaligned(owned.as_ptr());
        }) {
            meta.blocks.remove(&next_index);
            meta.mapped_bytes = meta
                .mapped_bytes
                .saturating_sub(state.block_size as usize);
            meta.block_count = next_index;
            owned.disarm();
            drop(meta);
            drop(owned);
            return E_POINTER;
        }
        drop(meta);
        let _ = owned.into_raw();
        S_OK
    } else {
        if !out_idx.publish(None, || pdw_block_index.write_unaligned(next_index)) {
            return E_POINTER;
        }
        meta.block_count = new_count;
        S_OK
    }
}

unsafe extern "win64" fn block_map_trim_ending_blocks(
    this: *mut c_void,
    c_blocks_to_trim: u32,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let _io_op = state.io_op.lock().unwrap_or_else(|e| e.into_inner());

    let (target, new_bytes) = {
        let mut meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        if !state.can_write {
            return hresult_from_win32(err::ERROR_ACCESS_DENIED);
        }
        if c_blocks_to_trim > meta.block_count {
            return MF_E_INVALIDINDEX;
        }
        if c_blocks_to_trim == 0 {
            return S_OK;
        }
        let target = meta.block_count - c_blocks_to_trim;
        // Retail InternalSetSize (0x10028b81 -> 0x1005f60d): refuse to trim
        // any block index with a live mapped CFileBuffer or in-flight writeback.
        for (&idx, entry) in meta.blocks.iter() {
            if idx >= target && (entry.active_buffers > 0 || entry.writeback_in_flight > 0) {
                return E_UNEXPECTED;
            }
        }
        let Some(bytes) = u64::from(target).checked_mul(u64::from(state.block_size)) else {
            return E_UNEXPECTED;
        };
        meta.trimming_from = Some(target);
        (target, bytes)
    };
    let mut trim_guard = TrimGuard {
        state: &state,
        active: true,
    };

    let pin = match state.pin_io() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let cur_len = match pin.file.file().metadata() {
        Ok(m) => m.len(),
        Err(e) => return io_error_to_hr(&e),
    };
    if cur_len > new_bytes {
        if let Err(e) = pin.file.file().set_len(new_bytes) {
            return io_error_to_hr(&e);
        }
    }
    drop(pin);

    let mut meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
    trim_guard.active = false;
    meta.trimming_from = None;
    state.meta_cv.notify_all();
    if meta.lifecycle != MapLifecycle::Open {
        return MF_E_SHUTDOWN;
    }
    let before = meta.blocks.len();
    meta.blocks.retain(|&idx, _| idx < target);
    let removed = before - meta.blocks.len();
    meta.mapped_bytes = meta
        .mapped_bytes
        .saturating_sub(removed.saturating_mul(state.block_size as usize));
    meta.block_count = target;
    if new_bytes < meta.physical_size {
        meta.physical_size = new_bytes;
    }
    S_OK
}

unsafe extern "win64" fn block_map_commit_block(
    this: *mut c_void,
    p_buffer: *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    {
        let meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
    }
    if !state.can_write {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    if p_buffer.is_null() {
        return E_INVALIDARG;
    }
    // Pin buffer state from our private registry (never read guest memory).
    let Some(buf_state) = LIVE_FILE_BUFFERS.pin(p_buffer) else {
        return E_INVALIDARG;
    };
    if buf_state.map.owner_id != state.owner_id {
        return E_INVALIDARG;
    }

    {
        let mut meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        if buf_state.index >= meta.block_count {
            return E_INVALIDARG;
        }
        let Some(entry) = meta.blocks.get_mut(&buf_state.index) else {
            return E_INVALIDARG;
        };
        if !Arc::ptr_eq(&entry.data, &buf_state.data) {
            return E_INVALIDARG;
        }
        entry.dirty_gen = entry.dirty_gen.saturating_add(1);
        entry.loaded = true;
    }
    S_OK
}

unsafe extern "win64" fn block_map_get_block(
    this: *mut c_void,
    dw_block_index: u32,
    dw_flags: u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_buf) = capture_out(pp_buffer) else {
        return E_POINTER;
    };
    if !out_buf.publish(None, || pp_buffer.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let cache_only = (dw_flags & 1) != 0;

    let mut meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
    while meta.trimming_from.is_some_and(|t| dw_block_index >= t)
        && meta.lifecycle == MapLifecycle::Open
    {
        meta = state.meta_cv.wait(meta).unwrap_or_else(|e| e.into_inner());
    }
    if meta.lifecycle != MapLifecycle::Open {
        // Retail mfnetcore.dll 0x1002b44e: GetBlock returns MF_E_SHUTDOWN when closed.
        return MF_E_SHUTDOWN;
    }
    if dw_block_index >= meta.block_count {
        return MF_E_INVALIDINDEX;
    }
    if let Some(entry) = meta.blocks.get(&dw_block_index) {
        if cache_only && !entry.loaded {
            return MF_E_INVALIDREQUEST;
        }
        let data = Arc::clone(&entry.data);
        let owned = match alloc_file_buffer_unregistered(Arc::clone(&state), dw_block_index, data) {
            Ok(o) => o,
            Err(hr) => return hr,
        };
        meta.blocks.get_mut(&dw_block_index).unwrap().active_buffers += 1;
        owned.arm();
        if !out_buf.publish(None, || pp_buffer.write_unaligned(owned.as_ptr())) {
            if let Some(e) = meta.blocks.get_mut(&dw_block_index) {
                e.active_buffers = e.active_buffers.saturating_sub(1);
            }
            owned.disarm();
            drop(meta);
            drop(owned);
            return E_POINTER;
        }
        drop(meta);
        let _ = owned.into_raw();
        S_OK
    } else if cache_only {
        // Retail mfnetcore.dll 0x1002b485 -> InternalMapBlock(..., create=0) -> MF_E_INVALIDREQUEST.
        MF_E_INVALIDREQUEST
    } else {
        let Some(offset) = u64::from(dw_block_index).checked_mul(u64::from(state.block_size))
        else {
            return E_UNEXPECTED;
        };
        if meta.blocks.len() >= MAX_MAPPED_BLOCKS
            || meta.mapped_bytes.saturating_add(state.block_size as usize) > MAX_TOTAL_MAPPED_BYTES
        {
            return E_OUTOFMEMORY;
        }
        let block_data = match BlockData::new_zeroed(state.block_size) {
            Ok(d) => Arc::new(d),
            Err(hr) => return hr,
        };
        let owned = match alloc_file_buffer_unregistered(
            Arc::clone(&state),
            dw_block_index,
            Arc::clone(&block_data),
        ) {
            Ok(o) => o,
            Err(hr) => return hr,
        };
        let loaded = offset >= meta.physical_size;
        meta.mapped_bytes += state.block_size as usize;
        meta.blocks.insert(
            dw_block_index,
            BlockEntry {
                data: block_data,
                active_buffers: 1,
                loaded,
                dirty_gen: 0,
                flushed_gen: 0,
                writeback_in_flight: 0,
            },
        );
        owned.arm();
        if !out_buf.publish(None, || pp_buffer.write_unaligned(owned.as_ptr())) {
            meta.blocks.remove(&dw_block_index);
            meta.mapped_bytes = meta
                .mapped_bytes
                .saturating_sub(state.block_size as usize);
            owned.disarm();
            drop(meta);
            drop(owned);
            return E_POINTER;
        }
        drop(meta);
        let _ = owned.into_raw();
        S_OK
    }
}

unsafe extern "win64" fn block_map_begin_get_block(
    this: *mut c_void,
    dw_block_index: u32,
    dw_flags: u32,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }

    {
        let meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        if dw_block_index >= meta.block_count {
            return MF_E_INVALIDINDEX;
        }
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !LIVE_BLOCK_MAPS.pin(this).is_some_and(|current| Arc::ptr_eq(&current, &state)) {
        return E_INVALIDARG;
    }

    // Re-check map state after guest `AddRef` reentry.
    {
        let meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        if dw_block_index >= meta.block_count {
            return MF_E_INVALIDINDEX;
        }
    }

    let job = Arc::new(GetBlockJob {
        map: state,
        index: dw_block_index,
        load_contents: (dw_flags & 1) != 0,
        callback,
        state: state_ref,
        _permit: permit,
    });
    let worker = match LIVE_GET_BLOCK_JOBS.alloc(get_block_job_vtable(), Arc::clone(&job)) {
        Ok(w) => w,
        Err(hr) => return hr,
    };
    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker, null_mut());
    LIVE_GET_BLOCK_JOBS.release_pinned(worker, &job);
    hr
}

unsafe extern "win64" fn block_map_end_get_block(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_buf) = capture_out(pp_buffer) else {
        return E_POINTER;
    };
    if !p_result.is_null()
        && spans_overlap(
            pp_buffer as usize,
            size_of::<*mut c_void>(),
            p_result as usize,
            size_of::<usize>(),
        )
    {
        return E_INVALIDARG;
    }
    if !out_buf.publish(None, || pp_buffer.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let Some(pinned_result) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned_result.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<GetBlockCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.owner_id != state.owner_id {
        return E_INVALIDARG;
    }
    let mut slot = done.output.lock().unwrap_or_else(|e| e.into_inner());
    let entry = slot.take();
    match entry {
        Some(Ok(buf)) => {
            if !out_buf.publish(None, || pp_buffer.write_unaligned(buf.as_ptr())) {
                *slot = Some(Ok(buf));
                return E_POINTER;
            }
            drop(slot);
            let _ = buf.into_raw();
            S_OK
        }
        Some(Err(hr)) => hr,
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn block_map_begin_flush(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    {
        let meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
    }
    if !state.can_write {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !LIVE_BLOCK_MAPS.pin(this).is_some_and(|current| Arc::ptr_eq(&current, &state)) {
        return E_INVALIDARG;
    }

    // Re-check map state after guest `AddRef` reentry.
    {
        let meta = state.meta.lock().unwrap_or_else(|e| e.into_inner());
        if meta.lifecycle != MapLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
    }

    let job = Arc::new(FlushJob {
        map: state,
        callback,
        state: state_ref,
        _permit: permit,
    });
    let worker = match LIVE_FLUSH_JOBS.alloc(flush_job_vtable(), Arc::clone(&job)) {
        Ok(w) => w,
        Err(hr) => return hr,
    };
    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker, null_mut());
    LIVE_FLUSH_JOBS.release_pinned(worker, &job);
    hr
}

unsafe extern "win64" fn block_map_end_flush(
    this: *mut c_void,
    p_result: *mut c_void,
) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned_result) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned_result.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<FlushCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.owner_id != state.owner_id {
        return E_INVALIDARG;
    }
    done.output
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn block_map_close(this: *mut c_void) -> HRESULT {
    let Some(state) = LIVE_BLOCK_MAPS.pin(this) else {
        return E_INVALIDARG;
    };
    state.close_now();
    S_OK
}

fn block_map_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            block_map_qi as *const () as usize,
            block_map_add_ref as *const () as usize,
            block_map_release as *const () as usize,
            block_map_get_block_count as *const () as usize,
            block_map_get_block_size as *const () as usize,
            block_map_create_block as *const () as usize,
            block_map_trim_ending_blocks as *const () as usize,
            block_map_commit_block as *const () as usize,
            block_map_get_block as *const () as usize,
            block_map_begin_get_block as *const () as usize,
            block_map_end_get_block as *const () as usize,
            block_map_begin_flush as *const () as usize,
            block_map_end_flush as *const () as usize,
            block_map_close as *const () as usize,
        ]
    })
}

/// `HRESULT WINAPI MFCreateFileBlockMap(DWORD cbBlockSize, LPCWSTR lpFileName, DWORD dwDesiredAccess, DWORD dwShareMode, LPSECURITY_ATTRIBUTES lpSecurityAttributes, DWORD dwCreationDisposition, DWORD dwFlagsAndAttributes, IMFBlockMap **ppBlockMap)`
pub unsafe extern "win64" fn MFCreateFileBlockMap(
    cb_block_size: u32,
    lp_file_name: *const u16,
    dw_desired_access: u32,
    dw_share_mode: u32,
    lp_security_attributes: *mut c_void,
    dw_creation_disposition: u32,
    dw_flags_and_attributes: u32,
    pp_block_map: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_map) = capture_out(pp_block_map) else {
        return E_POINTER;
    };
    if !lp_security_attributes.is_null()
        && spans_overlap(
            pp_block_map as usize,
            size_of::<*mut c_void>(),
            lp_security_attributes as usize,
            SECURITY_ATTRIBUTES_WIN64_SIZE,
        )
    {
        return E_INVALIDARG;
    }
    if cb_block_size == 0
        || cb_block_size > MAX_BLOCK_SIZE
        || lp_file_name.is_null()
        || (dw_share_mode & FILE_SHARE_WRITE) != 0
    {
        let _ = out_map.publish(None, || pp_block_map.write_unaligned(null_mut()));
        return E_INVALIDARG;
    }
    if !lp_security_attributes.is_null()
        && !readable_bytes(lp_security_attributes.cast(), SECURITY_ATTRIBUTES_WIN64_SIZE)
    {
        let _ = out_map.publish(None, || pp_block_map.write_unaligned(null_mut()));
        return E_POINTER;
    }

    let raw_name = match read_guest_wide(lp_file_name, MAX_PATH_CHARS) {
        Ok(s) => s,
        Err(hr) => {
            let _ = out_map.publish(None, || pp_block_map.write_unaligned(null_mut()));
            return hr;
        }
    };
    let name_bytes = raw_name
        .encode_utf16()
        .count()
        .saturating_add(1)
        .saturating_mul(size_of::<u16>());
    if spans_overlap(
        pp_block_map as usize,
        size_of::<*mut c_void>(),
        lp_file_name as usize,
        name_bytes,
    ) {
        return E_INVALIDARG;
    }
    if !out_map.publish(None, || pp_block_map.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    if raw_name.is_empty() || is_remote_or_device_path(&raw_name) {
        return E_INVALIDARG;
    }

    let name_z = encode_wide_z(&raw_name);
    let mut full_buf = vec![0u16; 260];
    let mut full_len = GetFullPathNameW(
        name_z.as_ptr(),
        full_buf.len() as u32,
        full_buf.as_mut_ptr(),
        null_mut(),
    );
    if full_len == 0 {
        return hresult_from_win32(teb::last_error());
    }
    if full_len as usize >= full_buf.len() {
        if full_len as usize > MAX_PATH_CHARS {
            return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
        }
        full_buf.resize(full_len as usize + 1, 0);
        full_len = GetFullPathNameW(
            name_z.as_ptr(),
            full_buf.len() as u32,
            full_buf.as_mut_ptr(),
            null_mut(),
        );
        if full_len == 0 || full_len as usize >= full_buf.len() {
            return hresult_from_win32(teb::last_error());
        }
    }
    full_buf.truncate(full_len as usize);
    let full_str = String::from_utf16_lossy(&full_buf);
    let resolved_path = match enforce_guest_local_vfs_path(&full_str, true, E_INVALIDARG) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let resolved_z = encode_wide_z(&resolved_path);

    let open_flags =
        dw_flags_and_attributes & !(FILE_FLAG_OVERLAPPED | FILE_FLAG_BACKUP_SEMANTICS);
    // Security attributes were validated above; pass NULL to `CreateFileW` so
    // the short-lived Win32 handle cannot be inherited before we close it.
    let handle = CreateFileW(
        resolved_z.as_ptr(),
        dw_desired_access,
        dw_share_mode,
        null_mut(),
        dw_creation_disposition,
        open_flags,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return hresult_from_win32(teb::last_error());
    }

    // Immediately adopt the underlying `Arc<FileObj>` and close the Win32
    // handle table entry so guest code cannot guess, close, or seek our handle.
    // The OS fd and `FileShareLease` stay alive for the lifetime of `Arc<FileObj>`.
    let file_obj = get_file(handle);
    let _ = CloseHandle(handle);
    let Some(file_obj) = file_obj else {
        return E_UNEXPECTED;
    };

    if file_obj.kind != FileKind::Disk
        || file_obj.host_path.is_none()
        || file_obj.win_path.is_empty()
        || is_remote_or_device_path(&file_obj.win_path)
    {
        return E_INVALIDARG;
    }
    let meta = match file_obj.file().metadata() {
        Ok(m) => m,
        Err(e) => return io_error_to_hr(&e),
    };
    if !meta.is_file() {
        return E_INVALIDARG;
    }

    // Retail mfnetcore.dll 0x10026f2a..39: align cbBlockSize up to the volume's
    // actual sector size queried from the pinned open file descriptor. Never
    // fall back to a fabricated constant if the volume geometry query fails.
    let (_, _, _, _, bps) = match volume_geometry(&file_obj) {
        Ok(geom) => geom,
        Err(code) => return hresult_from_win32(code),
    };
    if bps == 0 || bps > MAX_BLOCK_SIZE {
        return E_UNEXPECTED;
    }
    let sector = u64::from(bps);
    let Some(aligned) = u64::from(cb_block_size)
        .checked_add(sector - 1)
        .and_then(|v| (v / sector).checked_mul(sector))
    else {
        return E_INVALIDARG;
    };
    if aligned == 0 || aligned > u64::from(MAX_BLOCK_SIZE) {
        return E_INVALIDARG;
    }
    let block_size = aligned as u32;

    let file_size_u64 = meta.len();
    if file_size_u64 > MAX_FILE_BYTES || file_size_u64 % u64::from(block_size) != 0 {
        return E_UNEXPECTED;
    }
    let Ok(block_count) = u32::try_from(file_size_u64 / u64::from(block_size)) else {
        return E_UNEXPECTED;
    };

    let can_read =
        (file_obj.access & (GENERIC_READ_ACCESS | GENERIC_ALL_ACCESS | FILE_READ_DATA_ACCESS)) != 0;
    let can_write =
        (file_obj.access & (GENERIC_WRITE_ACCESS | GENERIC_ALL_ACCESS | FILE_WRITE_DATA_ACCESS))
            != 0;

    let state = Arc::new(FileBlockMapState {
        owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
        cache_claimed: AtomicBool::new(false),
        block_size,
        can_read,
        can_write,
        io_op: Mutex::new(()),
        meta: Mutex::new(BlockMapMeta {
            lifecycle: MapLifecycle::Open,
            block_count,
            physical_size: file_size_u64,
            trimming_from: None,
            blocks: HashMap::new(),
            mapped_bytes: 0,
        }),
        meta_cv: Condvar::new(),
        io: Mutex::new(IoHandleState {
            file: Some(file_obj),
            closing: false,
            active_ops: 0,
        }),
        io_cv: Condvar::new(),
    });
    let raw = match LIVE_BLOCK_MAPS.alloc(block_map_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if !out_map.publish(None, || pp_block_map.write_unaligned(raw)) {
        let dropped = LIVE_BLOCK_MAPS.revoke(raw);
        drop(dropped);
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
    use crate::com::{
        com_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, ComPtr, com_release, qi_helper,
        ComObj,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::mf::receive_com;
    use crate::misc::mfplat::IID_IMFAttributes;
    use crate::misc::mfreadwrite::IID_IMFByteStream;
    use std::ptr::null;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    static SERIAL: Mutex<()> = Mutex::new(());
    static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const FALSE: i32 = 0;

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
            let unique = format!("mf-plugin124-{tag}-{}-{seq}", std::process::id());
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

    struct ReentrantState {
        map: ComPtr,
        end_hr: Mutex<Option<HRESULT>>,
        count_seen: Mutex<Option<u32>>,
        done: mpsc::Sender<()>,
        entered: AtomicBool,
    }

    unsafe extern "win64" fn reentrant_cb_qi(
        this: *mut ComObj<ReentrantState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn reentrant_cb_params(
        _this: *mut ComObj<ReentrantState>,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn reentrant_cb_invoke(
        this: *mut ComObj<ReentrantState>,
        result: *mut c_void,
    ) -> HRESULT {
        let st = ComObj::inner(this);
        st.entered.store(true, Ordering::Release);
        let mut buf: *mut c_void = null_mut();
        let hr = com_call_slot(
            st.map.as_ptr(),
            10, // EndGetBlock
            result as u64,
            (&raw mut buf) as u64,
            0,
        );
        if hr == S_OK && !buf.is_null() {
            let mut cnt = 0u32;
            let _ = com_call_slot(st.map.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0);
            *st.count_seen.lock().unwrap() = Some(cnt);
            com_call_release(buf);
        }
        *st.end_hr.lock().unwrap() = Some(hr);
        let _ = st.done.send(());
        S_OK
    }

    fn reentrant_cb_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                reentrant_cb_qi as *const () as usize,
                com_add_ref::<ReentrantState> as *const () as usize,
                com_release::<ReentrantState> as *const () as usize,
                reentrant_cb_params as *const () as usize,
                reentrant_cb_invoke as *const () as usize,
            ]
        })
    }

    /// Hostile test callback whose `AddRef` performs a configurable reentry
    /// mutation (corrupting its own vtable, making an output page read-only,
    /// or releasing the owning COM object) to test post-reentry checks and
    /// operation pins.
    enum HostileAction {
        CorruptSelfVtbl(*const usize),
        ReplaceStateTable(*mut *const usize, *const usize),
        ProtectOutputReadOnly(*mut c_void),
        ReleaseOwner(*mut c_void),
    }

    unsafe impl Send for HostileAction {}
    unsafe impl Sync for HostileAction {}

    struct HostileCallbackState {
        action: Mutex<Option<HostileAction>>,
        saved_vtbl: *const usize,
        addref_calls: AtomicUsize,
        release_calls: AtomicUsize,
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
                    HostileAction::ReplaceStateTable(state, replacement) => {
                        state.write_unaligned(replacement);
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

    #[test]
    fn callback_cannot_substitute_state_before_its_first_addref() {
        unsafe {
            let make = |action| ComObj::new(hostile_cb_vtable(), HostileCallbackState {
                action: Mutex::new(action),
                saved_vtbl: hostile_cb_vtable(),
                addref_calls: AtomicUsize::new(0),
                release_calls: AtomicUsize::new(0),
                done: None,
            });
            let state = make(None);
            // Even an identical copy at a different address is a new table.
            let replacement = hostile_cb_vtable().cast::<[usize; 5]>().read_unaligned();
            let cb = make(Some(HostileAction::ReplaceStateTable(state.cast(), replacement.as_ptr())));
            assert!(matches!(retain_targets(cb.cast(), state.cast()), Err(E_POINTER)));
            assert_eq!(ComObj::inner(state).addref_calls.load(Ordering::Acquire), 0);
            assert_eq!(ComObj::inner(cb).release_calls.load(Ordering::Acquire), 1);
            (*state).vtbl = hostile_cb_vtable();
            ComObj::release(cb);
            ComObj::release(state);
        }
    }

    unsafe extern "win64" fn hostile_cb_release(this: *mut ComObj<HostileCallbackState>) -> u32 {
        ComObj::inner(this)
            .release_calls
            .fetch_add(1, Ordering::AcqRel);
        com_release(this)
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
        if let Some(ref tx) = ComObj::inner(this).done {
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
                hostile_cb_release as *const () as usize,
                hostile_cb_params as *const () as usize,
                hostile_cb_invoke as *const () as usize,
            ]
        })
    }

    #[repr(C)]
    struct ForgedCom {
        vtbl: *const usize,
        refs: u32,
        pad: u32,
        bogus: usize,
    }

    fn utf16_odd(s: &str) -> Vec<u8> {
        let mut buf = vec![0xA5u8];
        for unit in s.encode_utf16().chain([0]) {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        buf.push(0xA5);
        buf
    }

    #[test]
    fn file_scheme_plugin_abi_guards_unaligned_and_vfs_open() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("scheme");
        let payload = b"FILE-SCHEME-PLUGIN-124-PAYLOAD!!";
        std::fs::write(fx.root.join("sample.bin"), payload).unwrap();

        unsafe {
            let pages = GuardPages::new();

            // Exact retail MFCreateFileSchemePlugin error codes + guard pages.
            assert_eq!(
                MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.noaccess().cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.straddle(4).cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, pages.ro.cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateFileSchemePlugin(
                    &IID_IMF_SCHEME_HANDLER,
                    (usize::MAX - 3) as *mut *mut c_void,
                ),
                E_POINTER
            );

            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(MFCreateFileSchemePlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());
            out = 1usize as *mut c_void;
            assert_eq!(
                MFCreateFileSchemePlugin(pages.noaccess().cast(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            out = 1usize as *mut c_void;
            assert_eq!(
                MFCreateFileSchemePlugin(&IID_IMFAttributes, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Odd-aligned IID + odd-aligned output pointer with sentinel guard bytes.
            let mut iid_raw = [0xCCu8; 18];
            iid_raw[1..17].copy_from_slice(&IID_IMF_SCHEME_HANDLER.to_bytes());
            let mut ptr_raw = [0xDDu8; 10];
            let ptr_out = ptr_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateFileSchemePlugin(iid_raw.as_ptr().add(1).cast::<Guid>(), ptr_out),
                S_OK
            );
            assert_eq!((ptr_raw[0], ptr_raw[9]), (0xDD, 0xDD));
            let plugin = ComPtr::from_raw(ptr_out.read_unaligned()).unwrap();

            // QI identity and negative IIDs.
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

            // Reject remote URLs, UNC escapes, devices, and non-drive Unix paths.
            for remote in [
                "http://example.invalid/a.bin",
                "https://example.invalid/a.bin",
                "rtsp://example.invalid/a.bin",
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
                        &[u.as_ptr().add(1) as u64, 0, 0, 0, cb.as_ptr() as u64, 0],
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
                        0,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );

            // Guard-page URL and cancel cookie.
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[pages.noaccess() as u64, 0, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            let mut url_buf =
                utf16_odd(&format!("file:///{}/sample.bin", fx.win_prefix.replace('\\', "/")));
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        0,
                        0,
                        pages.ro as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );

            // Reject own non-callback COM object passed as pCallback.
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        0,
                        0,
                        0,
                        plugin.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );

            // Positive async file open with odd-aligned URL and odd-aligned cookie;
            // mutate caller URL immediately after BeginCreateObject to verify ownership.
            let mut cookie_raw = [0xEEu8; 10];
            let cookie_out = cookie_raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_buf.as_ptr().add(1) as u64,
                        0,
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

            // EndCreateObject guard-page and overlapping-output checks do NOT consume result.
            let mut kind_ok = 0u32;
            let mut obj_ok: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    pages.ro as u64,
                    (&raw mut obj_ok) as u64,
                ),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind_ok) as u64,
                    pages.straddle(4) as u64,
                ),
                E_POINTER
            );
            let mut overlap_buf = [0u8; 16];
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    overlap_buf.as_mut_ptr() as u64,
                    overlap_buf.as_mut_ptr() as u64,
                ),
                E_INVALIDARG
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
                u32::from_le_bytes(kind_raw[1..5].try_into().unwrap()),
                MF_OBJECT_BYTESTREAM
            );
            let bs = ComPtr::from_raw(
                bs_raw.as_ptr().add(1).cast::<*mut c_void>().read_unaligned(),
            )
            .unwrap();
            assert!(bs.query_interface(&IID_IMFByteStream).is_ok());

            // Read back bytes from IMFByteStream (slot 9: Read).
            let mut read_buf = [0u8; 64];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    bs.as_ptr(),
                    9,
                    read_buf.as_mut_ptr() as u64,
                    read_buf.len() as u64,
                    (&raw mut got) as u64,
                ),
                S_OK
            );
            assert_eq!(&read_buf[..got as usize], payload);

            // Second EndCreateObject fails; CancelObjectCreation after completion fails.
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    async_res.as_ptr() as u64,
                    (&raw mut kind_ok) as u64,
                    (&raw mut obj_ok) as u64,
                ),
                MF_E_UNEXPECTED
            );
            assert_eq!(com_call_slot(plugin.as_ptr(), 5, 0, 0, 0), E_POINTER);
            assert_eq!(
                com_call_slot(plugin.as_ptr(), 5, cookie.as_ptr() as u64, 0, 0),
                MF_E_UNEXPECTED
            );

            // Verify MF_RESOLUTION_WRITE (0x20000) opens a writable byte stream.
            let url_rw =
                utf16_odd(&format!("file:///{}/sample.bin", fx.win_prefix.replace('\\', "/")));
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_rw.as_ptr().add(1) as u64,
                        MF_RESOLUTION_WRITE as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let rw_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut rw_kind = 0u32;
            let mut rw_obj: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    plugin.as_ptr(),
                    4,
                    rw_res.as_ptr() as u64,
                    (&raw mut rw_kind) as u64,
                    (&raw mut rw_obj) as u64,
                ),
                S_OK
            );
            assert_eq!(rw_kind, MF_OBJECT_BYTESTREAM);
            let rw_bs = ComPtr::from_raw(rw_obj).unwrap();
            let patch = b"RW124";
            let mut written = 0u32;
            assert_eq!(
                com_call_slot(
                    rw_bs.as_ptr(),
                    12, // IMFByteStream::Write
                    patch.as_ptr() as u64,
                    patch.len() as u64,
                    (&raw mut written) as u64,
                ),
                S_OK
            );
            assert_eq!(written as usize, patch.len());
            drop(rw_bs);
            drop(bs);
            let disk_now = std::fs::read(fx.root.join("sample.bin")).unwrap();
            assert!(disk_now.starts_with(patch));
        }
    }

    #[test]
    fn file_block_map_persistence_guards_reentrancy_and_trim() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("blockmap");
        let file_win = format!("{}\\blocks.dat", fx.win_prefix);

        unsafe {
            let pages = GuardPages::new();
            let mut path_odd = utf16_odd(&file_win);
            let path_ptr = path_odd.as_ptr().add(1).cast::<u16>();

            // Factory negative & guard-page checks.
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    pages.noaccess().cast(),
                ),
                E_POINTER
            );
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    pages.ro.cast(),
                ),
                E_POINTER
            );
            let mut map_out: *mut c_void = 1usize as *mut c_void;
            // Zero block size, oversized block size, & FILE_SHARE_WRITE rejected.
            assert_eq!(
                MFCreateFileBlockMap(
                    0,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut map_out,
                ),
                E_INVALIDARG
            );
            assert!(map_out.is_null());
            assert_eq!(
                MFCreateFileBlockMap(
                    MAX_BLOCK_SIZE + 1,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut map_out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut map_out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    pages.noaccess().cast(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut map_out,
                ),
                E_POINTER
            );

            // Create block map with non-sector-aligned request (1000 -> rounded up
            // to actual volume sector size from volume_geometry, no fallback).
            let mut out_odd = [0x44u8; 10];
            assert_eq!(
                MFCreateFileBlockMap(
                    1000,
                    path_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out_odd.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!((out_odd[0], out_odd[9]), (0x44, 0x44));
            path_odd.fill(b'Z');
            let map1 =
                ComPtr::from_raw(out_odd.as_ptr().add(1).cast::<*mut c_void>().read_unaligned())
                    .unwrap();
            assert!(map1.query_interface(&IID_IMF_BLOCK_MAP).is_ok());
            assert!(map1.query_interface(&IID_IMFAttributes).is_err());

            // GetBlockCount (slot 3) & GetBlockSize (slot 4) with odd-aligned outputs.
            let mut cnt_odd = [0x11u8; 6];
            let mut bsz_odd = [0x22u8; 6];
            assert_eq!(
                com_call_slot(map1.as_ptr(), 3, cnt_odd.as_mut_ptr().add(1) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(map1.as_ptr(), 4, bsz_odd.as_mut_ptr().add(1) as u64, 0, 0),
                S_OK
            );
            assert_eq!(u32::from_le_bytes(cnt_odd[1..5].try_into().unwrap()), 0);
            let block_size = u32::from_le_bytes(bsz_odd[1..5].try_into().unwrap());
            assert!(block_size >= 1000);
            // Verify block_size matches actual volume_geometry on this mount.
            let probe_z = encode_wide_z(&file_win);
            let probe_h = CreateFileW(
                probe_z.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(probe_h, INVALID_HANDLE_VALUE);
            let probe_file = get_file(probe_h).unwrap();
            let (_, _, _, _, actual_bps) = volume_geometry(&probe_file).unwrap();
            drop(probe_file);
            CloseHandle(probe_h);
            let expected_block_size = ((1000u32 - 1) / actual_bps + 1) * actual_bps;
            assert_eq!(block_size, expected_block_size);

            // CreateBlock (slot 5) for block 0 and write pattern via IMFMediaBuffer::Lock.
            let mut idx0 = 99u32;
            let mut buf0_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map1.as_ptr(),
                    5,
                    (&raw mut idx0) as u64,
                    (&raw mut buf0_raw) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(idx0, 0);
            let buf0 = ComPtr::from_raw(buf0_raw).unwrap();
            assert!(buf0.query_interface(&IID_IMFMediaBuffer).is_ok());
            assert_eq!(com_call_slot(buf0.as_ptr(), 6, 16, 0, 0), E_NOTIMPL);

            let mut locked_ptr: *mut u8 = null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            assert_eq!(
                com_call_slot(
                    buf0.as_ptr(),
                    3,
                    (&raw mut locked_ptr) as u64,
                    (&raw mut max_len) as u64,
                    (&raw mut cur_len) as u64,
                ),
                S_OK
            );
            assert!(!locked_ptr.is_null() && max_len == block_size && cur_len == block_size);
            let pattern = b"BLOCK0-PERSISTED-DATA-124!";
            std::ptr::copy_nonoverlapping(pattern.as_ptr(), locked_ptr, pattern.len());
            assert_eq!(com_call_slot(buf0.as_ptr(), 4, 0, 0, 0), S_OK);

            // CommitBlock (slot 7) + BeginFlush (slot 11) / EndFlush (slot 12).
            assert_eq!(
                com_call_slot(map1.as_ptr(), 7, buf0.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(map1.as_ptr(), 7, 0, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(map1.as_ptr(), 7, pages.noaccess() as u64, 0, 0),
                E_INVALIDARG
            );

            // TrimEndingBlocks (slot 6) fails with E_UNEXPECTED while buf0 is still pinned.
            assert_eq!(com_call_slot(map1.as_ptr(), 6, 1, 0, 0), E_UNEXPECTED);
            assert_eq!(com_call_slot(map1.as_ptr(), 6, 2, 0, 0), MF_E_INVALIDINDEX);

            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();
            assert_eq!(
                com_call_slot(map1.as_ptr(), 11, cb.as_ptr() as u64, 0, 0),
                S_OK
            );
            let flush_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(map1.as_ptr(), 12, flush_res.as_ptr() as u64, 0, 0),
                S_OK
            );
            // Second EndFlush on consumed result fails.
            assert_eq!(
                com_call_slot(map1.as_ptr(), 12, flush_res.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );

            // Re-entrant callback on BeginGetBlock (slot 9) calling EndGetBlock + GetBlockCount
            // directly inside Invoke without deadlocking.
            drop(buf0);
            let (r_tx, r_rx) = mpsc::channel::<()>();
            let r_obj = ComObj::new(
                reentrant_cb_vtable(),
                ReentrantState {
                    map: map1.clone(),
                    end_hr: Mutex::new(None),
                    count_seen: Mutex::new(None),
                    done: r_tx,
                    entered: AtomicBool::new(false),
                },
            );
            let r_cb = ComPtr::from_raw(r_obj.cast()).unwrap();
            assert_eq!(
                com_call_slot_raw(map1.as_ptr(), 9, &[0, 1, r_cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            r_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(ComObj::inner(r_obj).entered.load(Ordering::Acquire));
            assert_eq!(*ComObj::inner(r_obj).end_hr.lock().unwrap(), Some(S_OK));
            assert_eq!(*ComObj::inner(r_obj).count_seen.lock().unwrap(), Some(1));

            // Close map1 and reopen via OPEN_EXISTING to prove persistence.
            assert_eq!(com_call_slot(map1.as_ptr(), 13, 0, 0, 0), S_OK);
            let mut closed_buf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map1.as_ptr(), 8, 0, 0, (&raw mut closed_buf) as u64),
                MF_E_SHUTDOWN
            );
            drop(map1);

            let path2 = encode_wide_z(&file_win);
            let map2 = receive_com(|out| {
                MFCreateFileBlockMap(
                    block_size,
                    path2.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            let mut cnt2 = 0u32;
            assert_eq!(
                com_call_slot(map2.as_ptr(), 3, (&raw mut cnt2) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt2, 1);

            // Cache-only GetBlock (dwFlags=1) misses before BeginGetBlock.
            let mut miss_buf: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 1, (&raw mut miss_buf) as u64),
                MF_E_INVALIDREQUEST
            );
            assert!(miss_buf.is_null());

            // BeginGetBlock(0, 1, ...) reads persisted bytes from disk.
            assert_eq!(
                com_call_slot_raw(map2.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let read_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut loaded_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map2.as_ptr(),
                    10,
                    read_res.as_ptr() as u64,
                    (&raw mut loaded_raw) as u64,
                    0,
                ),
                S_OK
            );
            let loaded = ComPtr::from_raw(loaded_raw).unwrap();
            let mut ptr2: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(loaded.as_ptr(), 3, (&raw mut ptr2) as u64, 0, 0),
                S_OK
            );
            let mut got_bytes = vec![0u8; pattern.len()];
            std::ptr::copy_nonoverlapping(ptr2, got_bytes.as_mut_ptr(), pattern.len());
            assert_eq!(&got_bytes[..], pattern);
            assert_eq!(com_call_slot(loaded.as_ptr(), 4, 0, 0, 0), S_OK);

            // Verify existing file whose size is not a multiple of block_size fails with E_UNEXPECTED.
            let bad_win = format!("{}\\odd_size.dat", fx.win_prefix);
            std::fs::write(fx.root.join("odd_size.dat"), [0x33u8; 77]).unwrap();
            let bad_path = encode_wide_z(&bad_win);
            let mut bad_map: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    bad_path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut bad_map,
                ),
                E_UNEXPECTED
            );
            assert!(bad_map.is_null());

            // Cross-instance CommitBlock / EndGetBlock / EndFlush must reject foreign ownership.
            let other_win = format!("{}\\other.dat", fx.win_prefix);
            let other_path = encode_wide_z(&other_win);
            let map_other = receive_com(|out| {
                MFCreateFileBlockMap(
                    block_size,
                    other_path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            assert_eq!(
                com_call_slot(map_other.as_ptr(), 7, loaded.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );
            let mut cross_buf: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    map_other.as_ptr(),
                    10,
                    read_res.as_ptr() as u64,
                    (&raw mut cross_buf) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            assert!(cross_buf.is_null());
            assert_eq!(
                com_call_slot(map_other.as_ptr(), 12, flush_res.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(map_other.as_ptr(), 13, 0, 0, 0), S_OK);
            drop(map_other);

            // While loaded is alive, cache-only GetBlock(0, 1) succeeds.
            let mut hit_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 1, (&raw mut hit_raw) as u64),
                S_OK
            );
            com_call_release(hit_raw);
            drop(loaded);

            // Now unpinned, TrimEndingBlocks(1) succeeds and truncates backing file to 0 bytes.
            assert_eq!(com_call_slot(map2.as_ptr(), 6, 1, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(map2.as_ptr(), 3, (&raw mut cnt2) as u64, 0, 0),
                S_OK
            );
            assert_eq!(cnt2, 0);
            assert_eq!(com_call_slot(map2.as_ptr(), 13, 0, 0, 0), S_OK);
            assert_eq!(
                std::fs::metadata(fx.root.join("blocks.dat")).unwrap().len(),
                0
            );
        }
    }

    #[test]
    fn rejects_forged_tampered_stale_cross_class_and_reentry_attacks() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("hardening");
        let sample_url = format!("file:///{}/sample.bin", fx.win_prefix.replace('\\', "/"));
        std::fs::write(fx.root.join("sample.bin"), b"HARDENED-124").unwrap();
        let map_win = format!("{}\\hardened.dat", fx.win_prefix);

        unsafe {
            let pages = GuardPages::new();
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();

            // 1. Forged COM headers for FileSchemePlugin, FileBlockMap, and FileBuffer.
            let mut forged_scheme = ForgedCom {
                vtbl: file_scheme_vtable(),
                refs: 1,
                pad: 0,
                bogus: 0xDEAD_BEEF,
            };
            let fs_ptr = (&raw mut forged_scheme).cast::<c_void>();
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(fs_ptr, &IID_IMF_SCHEME_HANDLER, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(com_call_slot_raw(fs_ptr, 1, &[]).unwrap() as u32, 0);
            assert_eq!(com_call_release(fs_ptr), 0);
            let url_z = encode_wide_z(&sample_url);
            assert_eq!(
                com_call_slot_raw(
                    fs_ptr,
                    3,
                    &[url_z.as_ptr() as u64, 0, 0, 0, cb.as_ptr() as u64, 0],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );
            let mut kind_out = 0u32;
            let mut obj_out: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    fs_ptr,
                    4,
                    0,
                    (&raw mut kind_out) as u64,
                    (&raw mut obj_out) as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(fs_ptr, 5, 1, 0, 0), E_INVALIDARG);

            let mut forged_map = ForgedCom {
                vtbl: block_map_vtable(),
                refs: 1,
                pad: 0,
                bogus: 0xCAFE_BABE,
            };
            let fm_ptr = (&raw mut forged_map).cast::<c_void>();
            out = 1usize as *mut c_void;
            assert_eq!(com_call_qi(fm_ptr, &IID_IMF_BLOCK_MAP, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(com_call_slot_raw(fm_ptr, 1, &[]).unwrap() as u32, 0);
            assert_eq!(com_call_release(fm_ptr), 0);
            let mut u32_out = 0u32;
            assert_eq!(com_call_slot(fm_ptr, 3, (&raw mut u32_out) as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 4, (&raw mut u32_out) as u64, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(fm_ptr, 5, (&raw mut u32_out) as u64, (&raw mut out) as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(fm_ptr, 6, 1, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 7, fm_ptr as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 8, 0, 0, (&raw mut out) as u64), E_INVALIDARG);
            assert_eq!(
                com_call_slot_raw(fm_ptr, 9, &[0, 0, cb.as_ptr() as u64, 0]).unwrap() as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(fm_ptr, 10, fm_ptr as u64, (&raw mut out) as u64, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 11, cb.as_ptr() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 12, fm_ptr as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fm_ptr, 13, 0, 0, 0), E_INVALIDARG);

            let mut forged_buf = ForgedCom {
                vtbl: file_buffer_vtable(),
                refs: 1,
                pad: 0,
                bogus: 0xFEED_FACE,
            };
            let fb_ptr = (&raw mut forged_buf).cast::<c_void>();
            out = 1usize as *mut c_void;
            assert_eq!(com_call_qi(fb_ptr, &IID_IMFMediaBuffer, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(com_call_slot_raw(fb_ptr, 1, &[]).unwrap() as u32, 0);
            assert_eq!(com_call_release(fb_ptr), 0);
            let mut ptr_u8: *mut u8 = null_mut();
            assert_eq!(com_call_slot(fb_ptr, 3, (&raw mut ptr_u8) as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fb_ptr, 4, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fb_ptr, 5, (&raw mut u32_out) as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fb_ptr, 6, 16, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(fb_ptr, 7, (&raw mut u32_out) as u64, 0, 0), E_INVALIDARG);

            // 2. Tampered live COM headers, cross-class confusion, and header-overlap outputs.
            let plugin = receive_com(|p| MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                .unwrap();
            let map_path_z = encode_wide_z(&map_win);
            let map = receive_com(|p| {
                MFCreateFileBlockMap(
                    4096,
                    map_path_z.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    p,
                )
            })
            .unwrap();
            let mut idx0 = 0u32;
            let mut buf_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    5,
                    (&raw mut idx0) as u64,
                    (&raw mut buf_raw) as u64,
                    0,
                ),
                S_OK
            );
            let buf = ComPtr::from_raw(buf_raw).unwrap();

            // Output pointer overlapping own COM header is rejected with E_POINTER.
            assert_eq!(
                com_call_slot(map.as_ptr(), 3, map.as_ptr() as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(buf.as_ptr(), 5, buf.as_ptr() as u64, 0, 0),
                E_POINTER
            );

            // Cross-class calls and passing non-callback objects as pCallback fail.
            assert_eq!(file_scheme_cancel_object_creation(map.as_ptr(), buf.as_ptr()), E_INVALIDARG);
            assert_eq!(block_map_get_block_count(plugin.as_ptr(), &mut u32_out), E_INVALIDARG);
            assert_eq!(block_map_commit_block(map.as_ptr(), fb_ptr), E_INVALIDARG);
            assert_eq!(block_map_commit_block(map.as_ptr(), plugin.as_ptr()), E_INVALIDARG);
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 0, map.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(map.as_ptr(), 11, buf.as_ptr() as u64, 0, 0),
                E_INVALIDARG
            );

            // Corrupt live map header's vtbl slot: direct dispatch through saved
            // vtable must reject, and restoring vtbl allows clean release.
            let hdr = map.as_ptr().cast::<*const usize>();
            let saved_vtbl = hdr.read_unaligned();
            hdr.write_unaligned(pages.noaccess().cast::<usize>());
            assert_eq!(block_map_get_block_count(map.as_ptr(), &mut u32_out), E_INVALIDARG);
            assert_eq!(block_map_add_ref(map.as_ptr()), 0);
            assert_eq!(block_map_release(map.as_ptr()), 0);
            hdr.write_unaligned(saved_vtbl);
            assert_eq!(block_map_get_block_count(map.as_ptr(), &mut u32_out), S_OK);
            assert_eq!(u32_out, 1);

            // 3. Reentrant callback mutating its own vtable during AddRef is rejected
            //    without invoking the corrupted vtable.
            let bad_cb_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::CorruptSelfVtbl(
                        pages.noaccess().cast::<usize>(),
                    ))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    release_calls: AtomicUsize::new(0),
                    done: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 0, bad_cb_raw as u64, 0]).unwrap()
                    as HRESULT,
                E_POINTER
            );
            assert_eq!(
                ComObj::inner(bad_cb_raw).release_calls.load(Ordering::Acquire),
                0
            );
            // Restore vtable so our test cleans up its ComObj cleanly.
            (*bad_cb_raw).vtbl = ComObj::inner(bad_cb_raw).saved_vtbl;
            ComObj::release(bad_cb_raw); // balances AddRef from retain_callback
            ComObj::release(bad_cb_raw); // balances initial creation

            // 4. Reentrant callback making ppCancelCookie read-only during
            //    FileSchemePlugin::BeginCreateObject is caught after reentry.
            let cookie_page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!cookie_page.is_null());
            let (ro_tx, ro_rx) = mpsc::channel::<()>();
            let ro_cb_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::ProtectOutputReadOnly(cookie_page))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    release_calls: AtomicUsize::new(0),
                    done: Some(ro_tx),
                },
            );
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_z.as_ptr() as u64,
                        0,
                        0,
                        cookie_page as u64,
                        ro_cb_raw as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            let _ = ro_rx.recv_timeout(Duration::from_secs(5));
            ComObj::release(ro_cb_raw);
            let _ = VirtualFree(cookie_page, 0, MEM_RELEASE);

            // 5. Reentrant final Release of FileSchemePlugin during callback AddRef:
            //    operation pin keeps outer call valid, stale ref fails afterwards.
            let ephemeral_plugin =
                receive_com(|p| MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                    .unwrap()
                    .into_raw();
            let (rel_tx, rel_rx) = mpsc::channel::<()>();
            let rel_cb_raw = ComObj::new(
                hostile_cb_vtable(),
                HostileCallbackState {
                    action: Mutex::new(Some(HostileAction::ReleaseOwner(ephemeral_plugin))),
                    saved_vtbl: hostile_cb_vtable(),
                    addref_calls: AtomicUsize::new(0),
                    release_calls: AtomicUsize::new(0),
                    done: Some(rel_tx),
                },
            );
            assert_eq!(
                com_call_slot_raw(
                    ephemeral_plugin,
                    3,
                    &[url_z.as_ptr() as u64, 0, 0, 0, rel_cb_raw as u64, 0],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            rel_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // `ephemeral_plugin` was released during reentry -> now a stale ref!
            assert_eq!(file_scheme_add_ref(ephemeral_plugin), 0);
            assert_eq!(file_scheme_release(ephemeral_plugin), 0);
            assert_eq!(
                file_scheme_cancel_object_creation(ephemeral_plugin, cb.as_ptr()),
                E_INVALIDARG
            );
            ComObj::release(rel_cb_raw);

            // 6. Stale refs after final Release for FileBuffer and FileBlockMap.
            let stale_buf = buf.into_raw();
            assert_eq!(com_call_release(stale_buf), 0);
            assert_eq!(file_buffer_add_ref(stale_buf), 0);
            assert_eq!(file_buffer_release(stale_buf), 0);
            assert_eq!(file_buffer_unlock(stale_buf), E_INVALIDARG);
            assert_eq!(block_map_commit_block(map.as_ptr(), stale_buf), E_INVALIDARG);

            let stale_map = map.into_raw();
            assert_eq!(com_call_release(stale_map), 0);
            assert_eq!(block_map_add_ref(stale_map), 0);
            assert_eq!(block_map_release(stale_map), 0);
            assert_eq!(block_map_get_block_count(stale_map, &mut u32_out), E_INVALIDARG);

            // Verify sample file still untouched by failed opens.
            assert_eq!(std::fs::read(fx.root.join("sample.bin")).unwrap(), b"HARDENED-124");
            drop(rx);
            drop(cb);
            drop(plugin);
        }
    }

    #[test]
    fn vfs_rejections_read_only_access_dirty_writeback_and_close_races() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("vfs_races");

        unsafe {
            // 1. VFS / device / directory / unmounted rejections in MFCreateFileBlockMap.
            for bad in [
                r"\\server\share\a.dat",
                "//server/share/a.dat",
                r"\\.\PhysicalDrive0",
                r"\\.\pipe\plugin124",
                r"\??\C:\a.dat",
                r"\DosDevices\C:\a.dat",
                r"\Device\HarddiskVolume1\a.dat",
                &format!("{}\\NUL", fx.win_prefix),
                &format!("{}\\file.dat:ads", fx.win_prefix),
            ] {
                let w = encode_wide_z(bad);
                let mut out: *mut c_void = 1usize as *mut c_void;
                assert_eq!(
                    MFCreateFileBlockMap(
                        4096,
                        w.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ,
                        null_mut(),
                        CREATE_ALWAYS,
                        FILE_ATTRIBUTE_NORMAL,
                        &mut out,
                    ),
                    E_INVALIDARG,
                    "expected E_INVALIDARG for {bad:?}"
                );
                assert!(out.is_null());
            }

            // Directory with FILE_FLAG_BACKUP_SEMANTICS must be rejected.
            let dir_w = encode_wide_z(&fx.win_prefix);
            let mut dir_out: *mut c_void = null_mut();
            let dir_hr = MFCreateFileBlockMap(
                4096,
                dir_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                &mut dir_out,
            );
            assert!(dir_hr < 0 && dir_out.is_null());

            // Unmounted drive fails honestly with ERROR_PATH_NOT_FOUND.
            let unmounted_w = encode_wide_z(r"Q:\unmounted\blocks.dat");
            let mut unmounted_out: *mut c_void = null_mut();
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    unmounted_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    &mut unmounted_out,
                ),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert!(unmounted_out.is_null());

            // 2. Dirty writeback on last CFileBuffer::Release (without explicit
            //    BeginFlush) MUST be visible to immediate BeginGetBlock and reopen.
            let wb_win = format!("{}\\writeback.dat", fx.win_prefix);
            let wb_w = encode_wide_z(&wb_win);
            let map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    wb_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            let mut idx0 = 0u32;
            let mut buf_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map.as_ptr(), 5, (&raw mut idx0) as u64, (&raw mut buf_raw) as u64, 0),
                S_OK
            );
            let buf = ComPtr::from_raw(buf_raw).unwrap();
            let mut p: *mut u8 = null_mut();
            assert_eq!(com_call_slot(buf.as_ptr(), 3, (&raw mut p) as u64, 0, 0), S_OK);
            let msg = b"COMMIT-RELEASE-WRITEBACK-124!";
            std::ptr::copy_nonoverlapping(msg.as_ptr(), p, msg.len());
            assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(map.as_ptr(), 7, buf.as_ptr() as u64, 0, 0), S_OK);
            // Release buffer without explicit BeginFlush -> triggers serialized writeback.
            drop(buf);

            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut b2_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map.as_ptr(), 10, r.as_ptr() as u64, (&raw mut b2_raw) as u64, 0),
                S_OK
            );
            let b2 = ComPtr::from_raw(b2_raw).unwrap();
            let mut p2: *mut u8 = null_mut();
            assert_eq!(com_call_slot(b2.as_ptr(), 3, (&raw mut p2) as u64, 0, 0), S_OK);
            let mut got = vec![0u8; msg.len()];
            std::ptr::copy_nonoverlapping(p2, got.as_mut_ptr(), msg.len());
            assert_eq!(&got[..], msg);
            assert_eq!(com_call_slot(b2.as_ptr(), 4, 0, 0, 0), S_OK);
            drop(b2);
            assert_eq!(com_call_slot(map.as_ptr(), 13, 0, 0, 0), S_OK);
            drop(map);

            // Exclusive open after Close proves file handle & share lease were released.
            let excl = CreateFileW(
                wb_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(excl, INVALID_HANDLE_VALUE);
            CloseHandle(excl);

            // 3. Read-only block map: reads succeed, mutating calls fail with
            //    ERROR_ACCESS_DENIED, and Close succeeds cleanly.
            let ro_map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    wb_w.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            assert_eq!(
                com_call_slot(ro_map.as_ptr(), 5, (&raw mut idx0) as u64, 0, 0),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                com_call_slot(ro_map.as_ptr(), 6, 1, 0, 0),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                com_call_slot(ro_map.as_ptr(), 11, cb.as_ptr() as u64, 0, 0),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                com_call_slot_raw(ro_map.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let r_ro = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut ro_buf_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    ro_map.as_ptr(),
                    10,
                    r_ro.as_ptr() as u64,
                    (&raw mut ro_buf_raw) as u64,
                    0,
                ),
                S_OK
            );
            let ro_buf = ComPtr::from_raw(ro_buf_raw).unwrap();
            assert_eq!(
                com_call_slot(ro_map.as_ptr(), 7, ro_buf.as_ptr() as u64, 0, 0),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            drop(ro_buf);
            assert_eq!(com_call_slot(ro_map.as_ptr(), 13, 0, 0, 0), S_OK);
            drop(ro_map);

            // 4. Concurrent dirty-write / trim / close stress: no deadlock, no
            //    panic, and disk length stays block-aligned after Close.
            let race_win = format!("{}\\race.dat", fx.win_prefix);
            let race_w = encode_wide_z(&race_win);
            let race_map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    race_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            for _ in 0..4 {
                let mut i = 0u32;
                assert_eq!(
                    com_call_slot(race_map.as_ptr(), 5, (&raw mut i) as u64, 0, 0),
                    S_OK
                );
            }
            let m_w = race_map.clone();
            let m_t = race_map.clone();
            let m_c = race_map.clone();
            let t_write = std::thread::spawn(move || {
                for iter in 0u8..16 {
                    let mut b_raw: *mut c_void = null_mut();
                    let hr = com_call_slot(
                        m_w.as_ptr(),
                        8,
                        (iter % 4) as u64,
                        0,
                        (&raw mut b_raw) as u64,
                    );
                    if hr == S_OK && !b_raw.is_null() {
                        let mut ptr: *mut u8 = null_mut();
                        if com_call_slot(b_raw, 3, (&raw mut ptr) as u64, 0, 0) == S_OK
                            && !ptr.is_null()
                        {
                            *ptr = iter;
                            let _ = com_call_slot(b_raw, 4, 0, 0, 0);
                            let _ = com_call_slot(m_w.as_ptr(), 7, b_raw as u64, 0, 0);
                        }
                        com_call_release(b_raw);
                    }
                }
            });
            let t_trim = std::thread::spawn(move || {
                for _ in 0..8 {
                    let _ = com_call_slot(m_t.as_ptr(), 6, 1, 0, 0);
                }
            });
            let t_close = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(2));
                let _ = com_call_slot(m_c.as_ptr(), 13, 0, 0, 0);
            });
            t_write.join().unwrap();
            t_trim.join().unwrap();
            t_close.join().unwrap();
            assert_eq!(com_call_slot(race_map.as_ptr(), 13, 0, 0, 0), S_OK);
            drop(race_map);
            let final_len = std::fs::metadata(fx.root.join("race.dat")).unwrap().len();
            assert_eq!(final_len % 4096, 0);
        }
    }

    #[test]
    fn unloaded_get_block_does_not_cache_zeroes_and_load_writeback_is_ordered() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("unloaded_race");
        let file_win = format!("{}\\unloaded.dat", fx.win_prefix);
        let file_w = encode_wide_z(&file_win);

        unsafe {
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();

            // Seed block 0 on disk with persisted non-zero bytes.
            let map1 = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    file_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            let mut block_size = 0u32;
            assert_eq!(
                com_call_slot(map1.as_ptr(), 4, (&raw mut block_size) as u64, 0, 0),
                S_OK
            );
            let mut idx0 = 0u32;
            let mut b0_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map1.as_ptr(),
                    5,
                    (&raw mut idx0) as u64,
                    (&raw mut b0_raw) as u64,
                    0,
                ),
                S_OK
            );
            let b0 = ComPtr::from_raw(b0_raw).unwrap();
            let mut p0: *mut u8 = null_mut();
            assert_eq!(com_call_slot(b0.as_ptr(), 3, (&raw mut p0) as u64, 0, 0), S_OK);
            let persisted = b"PERSISTED-UNLOADED-CHECK!";
            std::ptr::copy_nonoverlapping(persisted.as_ptr(), p0, persisted.len());
            assert_eq!(com_call_slot(b0.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(map1.as_ptr(), 7, b0.as_ptr() as u64, 0, 0), S_OK);
            drop(b0);
            assert_eq!(com_call_slot(map1.as_ptr(), 13, 0, 0, 0), S_OK);
            drop(map1);

            // Reopen OPEN_EXISTING and verify GetBlock(0, 0) does not cache zeroes as loaded.
            let map2 = receive_com(|out| {
                MFCreateFileBlockMap(
                    block_size,
                    file_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();

            let mut unloaded_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 0, (&raw mut unloaded_raw) as u64),
                S_OK
            );
            let unloaded = ComPtr::from_raw(unloaded_raw).unwrap();

            // Cache-only GetBlock(0, 1) must still miss while block 0 is unloaded.
            let mut miss_raw: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 1, (&raw mut miss_raw) as u64),
                MF_E_INVALIDREQUEST
            );
            assert!(miss_raw.is_null());

            // BeginGetBlock(0, 1) must read persisted disk bytes instead of returning zeroes.
            assert_eq!(
                com_call_slot_raw(map2.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let load_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut loaded_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map2.as_ptr(),
                    10,
                    load_res.as_ptr() as u64,
                    (&raw mut loaded_raw) as u64,
                    0,
                ),
                S_OK
            );
            let loaded = ComPtr::from_raw(loaded_raw).unwrap();
            let mut p_loaded: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(loaded.as_ptr(), 3, (&raw mut p_loaded) as u64, 0, 0),
                S_OK
            );
            let mut got = vec![0u8; persisted.len()];
            std::ptr::copy_nonoverlapping(p_loaded, got.as_mut_ptr(), persisted.len());
            assert_eq!(&got[..], persisted);
            assert_eq!(com_call_slot(loaded.as_ptr(), 4, 0, 0, 0), S_OK);

            // Once loaded, cache-only GetBlock(0, 1) succeeds.
            let mut hit_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 1, (&raw mut hit_raw) as u64),
                S_OK
            );
            com_call_release(hit_raw);
            drop(loaded);
            drop(unloaded);

            // Verify BeginGetBlock(0, 0) also does not cache zeroes as loaded on existing disk block.
            assert_eq!(
                com_call_slot_raw(map2.as_ptr(), 9, &[0, 0, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let async_unloaded_res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut async_unloaded_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map2.as_ptr(),
                    10,
                    async_unloaded_res.as_ptr() as u64,
                    (&raw mut async_unloaded_raw) as u64,
                    0,
                ),
                S_OK
            );
            let async_unloaded = ComPtr::from_raw(async_unloaded_raw).unwrap();

            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 1, (&raw mut miss_raw) as u64),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(
                com_call_slot_raw(map2.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let load_res2 = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut loaded_raw2: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map2.as_ptr(),
                    10,
                    load_res2.as_ptr() as u64,
                    (&raw mut loaded_raw2) as u64,
                    0,
                ),
                S_OK
            );
            let loaded2 = ComPtr::from_raw(loaded_raw2).unwrap();
            let mut p_loaded2: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(loaded2.as_ptr(), 3, (&raw mut p_loaded2) as u64, 0, 0),
                S_OK
            );
            std::ptr::copy_nonoverlapping(p_loaded2, got.as_mut_ptr(), persisted.len());
            assert_eq!(&got[..], persisted);
            assert_eq!(com_call_slot(loaded2.as_ptr(), 4, 0, 0, 0), S_OK);
            drop(loaded2);
            drop(async_unloaded);

            // Load/writeback ordering: writer commits monotonically increasing byte fills
            // and drops buffers (triggering writeback); reader loads concurrently via
            // LocalBlockMap::load and must never observe stale regression or torn contents.
            let local = LocalBlockMap::pin(map2.as_ptr()).unwrap();
            assert!(local.is_open());
            assert!(local.live(map2.as_ptr()));

            // Initialize block 0 to 0 before starting monotonic stress.
            let mut init_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 0, (&raw mut init_raw) as u64),
                S_OK
            );
            let mut p_init: *mut u8 = null_mut();
            assert_eq!(com_call_slot(init_raw, 3, (&raw mut p_init) as u64, 0, 0), S_OK);
            std::ptr::write_bytes(p_init, 0, block_size as usize);
            assert_eq!(com_call_slot(init_raw, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(map2.as_ptr(), 7, init_raw as u64, 0, 0), S_OK);
            com_call_release(init_raw);

            let writer_done = Arc::new(AtomicBool::new(false));
            let writer_done_t = Arc::clone(&writer_done);
            let writer_map = map2.clone();
            let bs_usize = block_size as usize;
            let writer = std::thread::spawn(move || {
                let writer_local = LocalBlockMap::pin(writer_map.as_ptr()).unwrap();
                for seq in 1u8..=32 {
                    let b_raw = writer_local.load(0).unwrap();
                    let mut ptr: *mut u8 = null_mut();
                    assert_eq!(com_call_slot(b_raw, 3, (&raw mut ptr) as u64, 0, 0), S_OK);
                    std::ptr::write_bytes(ptr, seq, bs_usize);
                    assert_eq!(com_call_slot(b_raw, 4, 0, 0, 0), S_OK);
                    assert_eq!(com_call_slot(writer_map.as_ptr(), 7, b_raw as u64, 0, 0), S_OK);
                    com_call_release(b_raw);
                }
                writer_done_t.store(true, Ordering::Release);
            });

            let mut max_seen = 0u8;
            while !writer_done.load(Ordering::Acquire) {
                let raw = local.load(0).unwrap();
                let mut ptr: *mut u8 = null_mut();
                assert_eq!(com_call_slot(raw, 3, (&raw mut ptr) as u64, 0, 0), S_OK);
                let first = ptr.read_unaligned();
                assert!(first >= max_seen, "observed stale regression {first} < {max_seen}");
                max_seen = first;
                assert_eq!(com_call_slot(raw, 4, 0, 0, 0), S_OK);
                com_call_release(raw);
            }
            writer.join().unwrap();

            let final_raw = local.load(0).unwrap();
            let mut p_final: *mut u8 = null_mut();
            assert_eq!(com_call_slot(final_raw, 3, (&raw mut p_final) as u64, 0, 0), S_OK);
            let mut final_bytes = vec![0u8; bs_usize];
            std::ptr::copy_nonoverlapping(p_final, final_bytes.as_mut_ptr(), bs_usize);
            assert!(final_bytes.iter().all(|&b| b == 32));
            assert_eq!(com_call_slot(final_raw, 4, 0, 0, 0), S_OK);
            com_call_release(final_raw);

            // Verify LocalBlockMap::{close, is_open, release_pinned} (including tampered header).
            local.close();
            assert!(!local.is_open());
            let mut closed_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(map2.as_ptr(), 8, 0, 0, (&raw mut closed_raw) as u64),
                MF_E_SHUTDOWN
            );

            let map2_raw = map2.into_raw();
            map2_raw.cast::<usize>().write_unaligned(0xDEAD_BEEF);
            local.release_pinned(map2_raw);
            assert!(!local.live(map2_raw));
            assert_eq!(block_map_add_ref(map2_raw), 0);
        }
    }

    #[test]
    fn create_file_buffer_failure_does_not_leak_active_buffers_or_block_count() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("buf_alloc_fail");
        let target_w = encode_wide_z(&format!("{}\\target.dat", fx.win_prefix));

        struct BufferTableFiller(Vec<*mut c_void>);
        impl Drop for BufferTableFiller {
            fn drop(&mut self) {
                for ptr in self.0.drain(..) {
                    let dropped = LIVE_FILE_BUFFERS.revoke(ptr);
                    drop(dropped);
                }
            }
        }

        unsafe {
            let pages = GuardPages::new();
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();

            let map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    target_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();

            // Create block 0 with ppBuffer = NULL so block_count == 1 and active_buffers == 0.
            let mut idx0 = 99u32;
            assert_eq!(com_call_slot(map.as_ptr(), 5, (&raw mut idx0) as u64, 0, 0), S_OK);
            assert_eq!(idx0, 0);

            // Exhaust LIVE_FILE_BUFFERS cleanly using unregistered dummy entries.
            let map_state = LIVE_BLOCK_MAPS.pin(map.as_ptr()).unwrap();
            let dummy_data = Arc::new(BlockData::new_zeroed(4096).unwrap());
            let mut filler = BufferTableFiller(Vec::new());
            loop {
                let st = Arc::new(FileBufferState {
                    map: Arc::clone(&map_state),
                    index: 0,
                    data: Arc::clone(&dummy_data),
                    registered: AtomicBool::new(false),
                });
                match LIVE_FILE_BUFFERS.alloc(file_buffer_vtable(), st) {
                    Ok(raw) => filler.0.push(raw),
                    Err(hr) => {
                        assert_eq!(hr, E_OUTOFMEMORY);
                        break;
                    }
                }
            }
            assert!(!filler.0.is_empty());

            // 1. CreateBlock(&idx, &buf) fails with E_OUTOFMEMORY without leaking block_count.
            let mut idx1 = 99u32;
            let mut buf_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    5,
                    (&raw mut idx1) as u64,
                    (&raw mut buf_out) as u64,
                    0,
                ),
                E_OUTOFMEMORY
            );
            assert!(buf_out.is_null());
            let mut cnt = 0u32;
            assert_eq!(com_call_slot(map.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 1);

            // 2. GetBlock(0, 0) fails with E_OUTOFMEMORY without leaking active_buffers.
            assert_eq!(
                com_call_slot(map.as_ptr(), 8, 0, 0, (&raw mut buf_out) as u64),
                E_OUTOFMEMORY
            );
            assert!(buf_out.is_null());

            // 3. BeginGetBlock(0, 1) -> EndGetBlock fails with E_OUTOFMEMORY without leaking.
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    10,
                    res.as_ptr() as u64,
                    (&raw mut buf_out) as u64,
                    0,
                ),
                E_OUTOFMEMORY
            );
            assert!(buf_out.is_null());

            drop(filler);

            // TrimEndingBlocks(1) MUST succeed, proving zero active_buffers were leaked.
            assert_eq!(com_call_slot(map.as_ptr(), 6, 1, 0, 0), S_OK);
            assert_eq!(com_call_slot(map.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 0);

            // Read-only ppBuffer in CreateBlock fails with E_POINTER and does not bump block_count.
            assert_eq!(
                com_call_slot(map.as_ptr(), 5, (&raw mut idx0) as u64, pages.ro as u64, 0),
                E_POINTER
            );
            assert_eq!(com_call_slot(map.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 0);

            assert_eq!(com_call_slot(map.as_ptr(), 13, 0, 0, 0), S_OK);
        }
    }

    #[test]
    fn overlap_validation_for_outputs() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("overlap");
        let file_win = format!("{}\\overlap.dat", fx.win_prefix);
        std::fs::write(fx.root.join("sample.bin"), b"OVERLAP-124").unwrap();
        let sample_url = format!("file:///{}/sample.bin", fx.win_prefix.replace('\\', "/"));

        unsafe {
            let (tx, rx) = mpsc::channel::<ComPtr>();
            let cb = ComPtr::from_raw(ComObj::new(simple_cb_vtable(), tx).cast()).unwrap();

            // 1. MFCreateFileBlockMap output overlapping lpFileName or lpSecurityAttributes.
            let mut name_w = encode_wide_z(&file_win);
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    name_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    name_w.as_mut_ptr().cast(),
                ),
                E_INVALIDARG
            );
            let mut sec_attr = [0u8; SECURITY_ATTRIBUTES_WIN64_SIZE];
            assert_eq!(
                MFCreateFileBlockMap(
                    4096,
                    name_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    sec_attr.as_mut_ptr().cast(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    sec_attr.as_mut_ptr().add(8).cast(),
                ),
                E_INVALIDARG
            );

            // Create valid map & block 0 for COM method overlap checks.
            let map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    name_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();

            // 2. CreateBlock overlapping pdwBlockIndex and ppBuffer.
            let mut overlap_storage = [0u8; 16];
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    5,
                    overlap_storage.as_mut_ptr() as u64,
                    overlap_storage.as_mut_ptr().add(2) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            let mut cnt = 99u32;
            assert_eq!(com_call_slot(map.as_ptr(), 3, (&raw mut cnt) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 0);

            // Create block 0 cleanly and verify IMFMediaBuffer::Lock pairwise overlaps.
            let mut idx0 = 0u32;
            let mut buf_raw: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    5,
                    (&raw mut idx0) as u64,
                    (&raw mut buf_raw) as u64,
                    0,
                ),
                S_OK
            );
            let buf = ComPtr::from_raw(buf_raw).unwrap();
            let mut pb: *mut u8 = null_mut();
            let mut len_overlap = [0u8; 8];
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    (&raw mut pb) as u64,
                    len_overlap.as_mut_ptr() as u64,
                    len_overlap.as_mut_ptr() as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    (&raw mut pb) as u64,
                    len_overlap.as_mut_ptr() as u64,
                    len_overlap.as_mut_ptr().add(2) as u64,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    overlap_storage.as_mut_ptr() as u64,
                    overlap_storage.as_mut_ptr().add(4) as u64,
                    0,
                ),
                E_INVALIDARG
            );
            drop(buf);

            // 3. EndGetBlock ppBuffer overlapping pResult does not consume async result.
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb.as_ptr() as u64, 0]).unwrap()
                    as HRESULT,
                S_OK
            );
            let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    10,
                    res.as_ptr() as u64,
                    res.as_ptr() as u64,
                    0,
                ),
                E_INVALIDARG
            );
            let mut ok_buf: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    map.as_ptr(),
                    10,
                    res.as_ptr() as u64,
                    (&raw mut ok_buf) as u64,
                    0,
                ),
                S_OK
            );
            com_call_release(ok_buf);

            // 4. FileSchemePlugin::BeginCreateObject ppCancelCookie overlapping callback or URL.
            let plugin = receive_com(|p| MFCreateFileSchemePlugin(&IID_IMF_SCHEME_HANDLER, p))
                .unwrap();
            let mut url_w = encode_wide_z(&sample_url);
            assert_eq!(
                com_call_slot_raw(
                    plugin.as_ptr(),
                    3,
                    &[
                        url_w.as_ptr() as u64,
                        0,
                        0,
                        cb.as_ptr() as u64,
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
                        url_w.as_ptr() as u64,
                        0,
                        0,
                        url_w.as_mut_ptr() as u64,
                        cb.as_ptr() as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(map.as_ptr(), 13, 0, 0, 0), S_OK);
        }
    }

    struct SwapWatchState {
        swap_on_call: usize,
        target_obj: AtomicUsize,
        swap_vtbl: *const usize,
        saved_vtbl: *const usize,
        return_zero_addref: bool,
        addref_calls: AtomicUsize,
        orig_release_calls: AtomicUsize,
        orig_invoke_calls: AtomicUsize,
        swap_release_calls: AtomicUsize,
        swap_invoke_calls: AtomicUsize,
        swapped_tx: Option<mpsc::Sender<()>>,
    }

    unsafe impl Send for SwapWatchState {}
    unsafe impl Sync for SwapWatchState {}

    unsafe extern "win64" fn watch_cb_qi(
        this: *mut ComObj<SwapWatchState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFAsyncCallback])
    }

    unsafe extern "win64" fn watch_cb_add_ref(this: *mut ComObj<SwapWatchState>) -> u32 {
        let st = ComObj::inner(this);
        let call_idx = st.addref_calls.fetch_add(1, Ordering::AcqRel);
        if st.return_zero_addref {
            return 0;
        }
        let r = com_add_ref(this);
        if call_idx == st.swap_on_call {
            let target = st.target_obj.load(Ordering::Acquire);
            if target != 0 {
                (target as *mut *const usize).write_unaligned(st.swap_vtbl);
            } else {
                (*this).vtbl = st.swap_vtbl;
            }
            if let Some(ref tx) = st.swapped_tx {
                let _ = tx.send(());
            }
        }
        r
    }

    unsafe extern "win64" fn watch_cb_orig_release(this: *mut ComObj<SwapWatchState>) -> u32 {
        ComObj::inner(this)
            .orig_release_calls
            .fetch_add(1, Ordering::AcqRel);
        com_release(this)
    }

    unsafe extern "win64" fn watch_cb_swap_release(this: *mut ComObj<SwapWatchState>) -> u32 {
        ComObj::inner(this)
            .swap_release_calls
            .fetch_add(1, Ordering::AcqRel);
        com_release(this)
    }

    unsafe extern "win64" fn watch_cb_params(
        _this: *mut ComObj<SwapWatchState>,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn watch_cb_orig_invoke(
        this: *mut ComObj<SwapWatchState>,
        _result: *mut c_void,
    ) -> HRESULT {
        ComObj::inner(this)
            .orig_invoke_calls
            .fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    unsafe extern "win64" fn watch_cb_swap_invoke(
        this: *mut ComObj<SwapWatchState>,
        _result: *mut c_void,
    ) -> HRESULT {
        ComObj::inner(this)
            .swap_invoke_calls
            .fetch_add(1, Ordering::AcqRel);
        S_OK
    }

    fn watch_orig_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                watch_cb_qi as *const () as usize,
                watch_cb_add_ref as *const () as usize,
                watch_cb_orig_release as *const () as usize,
                watch_cb_params as *const () as usize,
                watch_cb_orig_invoke as *const () as usize,
            ]
        })
    }

    fn watch_swap_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                watch_cb_qi as *const () as usize,
                watch_cb_add_ref as *const () as usize,
                watch_cb_swap_release as *const () as usize,
                watch_cb_params as *const () as usize,
                watch_cb_swap_invoke as *const () as usize,
            ]
        })
    }

    #[test]
    fn method_watch_rejects_vtable_swap_at_submission_and_dispatch() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _platform = crate::misc::mf::tests::TestPlatform::start();
        let fx = TempDirFixture::new("method_watch");
        let file_w = encode_wide_z(&format!("{}\\watch.dat", fx.win_prefix));

        unsafe {
            let map = receive_com(|out| {
                MFCreateFileBlockMap(
                    4096,
                    file_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    out,
                )
            })
            .unwrap();
            let mut idx0 = 0u32;
            assert_eq!(com_call_slot(map.as_ptr(), 5, (&raw mut idx0) as u64, 0, 0), S_OK);

            // A. Callback swaps to ANOTHER valid executable vtable during AddRef at submission.
            let cb_sub = ComObj::new(
                watch_orig_vtable(),
                SwapWatchState {
                    swap_on_call: 0,
                    target_obj: AtomicUsize::new(0),
                    swap_vtbl: watch_swap_vtable(),
                    saved_vtbl: watch_orig_vtable(),
                    return_zero_addref: false,
                    addref_calls: AtomicUsize::new(0),
                    orig_release_calls: AtomicUsize::new(0),
                    orig_invoke_calls: AtomicUsize::new(0),
                    swap_release_calls: AtomicUsize::new(0),
                    swap_invoke_calls: AtomicUsize::new(0),
                    swapped_tx: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb_sub as u64, 0]).unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                ComObj::inner(cb_sub).swap_release_calls.load(Ordering::Acquire),
                0
            );
            assert_eq!(
                ComObj::inner(cb_sub).swap_invoke_calls.load(Ordering::Acquire),
                0
            );
            (*cb_sub).vtbl = ComObj::inner(cb_sub).saved_vtbl;
            while ComObj::release(cb_sub) > 0 {}

            // B. punkState AddRef swaps pCallback's vtable to another valid vtable at submission.
            let cb_victim = ComObj::new(
                watch_orig_vtable(),
                SwapWatchState {
                    swap_on_call: usize::MAX,
                    target_obj: AtomicUsize::new(0),
                    swap_vtbl: watch_swap_vtable(),
                    saved_vtbl: watch_orig_vtable(),
                    return_zero_addref: false,
                    addref_calls: AtomicUsize::new(0),
                    orig_release_calls: AtomicUsize::new(0),
                    orig_invoke_calls: AtomicUsize::new(0),
                    swap_release_calls: AtomicUsize::new(0),
                    swap_invoke_calls: AtomicUsize::new(0),
                    swapped_tx: None,
                },
            );
            let st_attacker = ComObj::new(
                watch_orig_vtable(),
                SwapWatchState {
                    swap_on_call: 0,
                    target_obj: AtomicUsize::new(cb_victim as usize),
                    swap_vtbl: watch_swap_vtable(),
                    saved_vtbl: watch_orig_vtable(),
                    return_zero_addref: false,
                    addref_calls: AtomicUsize::new(0),
                    orig_release_calls: AtomicUsize::new(0),
                    orig_invoke_calls: AtomicUsize::new(0),
                    swap_release_calls: AtomicUsize::new(0),
                    swap_invoke_calls: AtomicUsize::new(0),
                    swapped_tx: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb_victim as u64, st_attacker as u64])
                    .unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                ComObj::inner(cb_victim).swap_release_calls.load(Ordering::Acquire),
                0
            );
            assert_eq!(
                ComObj::inner(cb_victim).swap_invoke_calls.load(Ordering::Acquire),
                0
            );
            (*cb_victim).vtbl = ComObj::inner(cb_victim).saved_vtbl;
            while ComObj::release(cb_victim) > 0 {}
            while ComObj::release(st_attacker) > 0 {}

            // C. Callback swaps vtable on 2nd AddRef (inside MFCreateAsyncResult at dispatch).
            let (swap_tx, swap_rx) = mpsc::channel::<()>();
            let cb_disp = ComObj::new(
                watch_orig_vtable(),
                SwapWatchState {
                    swap_on_call: 1,
                    target_obj: AtomicUsize::new(0),
                    swap_vtbl: watch_swap_vtable(),
                    saved_vtbl: watch_orig_vtable(),
                    return_zero_addref: false,
                    addref_calls: AtomicUsize::new(0),
                    orig_release_calls: AtomicUsize::new(0),
                    orig_invoke_calls: AtomicUsize::new(0),
                    swap_release_calls: AtomicUsize::new(0),
                    swap_invoke_calls: AtomicUsize::new(0),
                    swapped_tx: Some(swap_tx),
                },
            );
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb_disp as u64, 0]).unwrap() as HRESULT,
                S_OK
            );
            swap_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while PENDING_ASYNC_OPS.load(Ordering::Acquire) > 0 {
                assert!(Instant::now() < deadline, "timed out waiting for async job cleanup");
                std::thread::yield_now();
            }
            assert_eq!(
                ComObj::inner(cb_disp).swap_invoke_calls.load(Ordering::Acquire),
                0
            );
            assert_eq!(
                ComObj::inner(cb_disp).orig_invoke_calls.load(Ordering::Acquire),
                0
            );
            assert_eq!(
                ComObj::inner(cb_disp).swap_release_calls.load(Ordering::Acquire),
                0
            );
            (*cb_disp).vtbl = ComObj::inner(cb_disp).saved_vtbl;
            while ComObj::release(cb_disp) > 0 {}

            // D. Callback whose AddRef returns 0 is rejected without calling Release.
            let cb_zero = ComObj::new(
                watch_orig_vtable(),
                SwapWatchState {
                    swap_on_call: usize::MAX,
                    target_obj: AtomicUsize::new(0),
                    swap_vtbl: watch_swap_vtable(),
                    saved_vtbl: watch_orig_vtable(),
                    return_zero_addref: true,
                    addref_calls: AtomicUsize::new(0),
                    orig_release_calls: AtomicUsize::new(0),
                    orig_invoke_calls: AtomicUsize::new(0),
                    swap_release_calls: AtomicUsize::new(0),
                    swap_invoke_calls: AtomicUsize::new(0),
                    swapped_tx: None,
                },
            );
            assert_eq!(
                com_call_slot_raw(map.as_ptr(), 9, &[0, 1, cb_zero as u64, 0]).unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                ComObj::inner(cb_zero).orig_release_calls.load(Ordering::Acquire),
                0
            );
            while ComObj::release(cb_zero) > 0 {}

            assert_eq!(com_call_slot(map.as_ptr(), 13, 0, 0, 0), S_OK);
        }
    }
}
