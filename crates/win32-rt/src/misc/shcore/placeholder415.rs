//! SHCore ordinal `#117` (`CreateRandomAccessStreamOnPlaceholderFile`).
//!
//! # Static ABI & behavioral evidence
//! Independently verified via read-only PE export/`.pdata`/`.rdata` inspection
//! and `llvm-objdump -d` against Microsoft Windows x64 `shcore.dll` +
//! `shcore.pdb` (ImageBase `0x180000000`) and caller/provider code in
//! `shell32.dll` (ImageBase `0x180000000`):
//!
//! - Export ordinal `#117` (`shcore.dll` RVA `0x787e0`, symbol
//!   `CreateRandomAccessStreamOnPlaceholderFile`; delay-imported by ordinal
//!   `#117` in `shell32.dll` IAT RVA `0x767710`, called at RVA `0x3c207d`):
//!   `HRESULT WINAPI CreateRandomAccessStreamOnPlaceholderFile(`
//!   `    LPCWSTR filePath,`              // arg 1: rcx / aarch64 x0
//!   `    UINT32 accessMode,`             // arg 2: edx / aarch64 w1 (FileAccessMode)
//!   `    UINT32 transactionType,`        // arg 3: r8d / aarch64 w2 (TransactionType)
//!   `    IUnknown *remoteStream,`        // arg 4: r9  / aarch64 x3
//!   `    IUnknown *placeholderState,`    // arg 5: [rsp+0x28] / aarch64 x4
//!   `    IUnknown *callback,`            // arg 6: [rsp+0x30] / aarch64 x5
//!   `    UINT32 flags,`                  // arg 7: [rsp+0x38] / aarch64 w6
//!   `    REFIID riid,`                   // arg 8: [rsp+0x40] / aarch64 x7
//!   `    void **ppv`                     // arg 9: [rsp+0x48] / aarch64 [sp+0x00]
//!   `);`
//!   All 9 arguments are integer/pointer slots; slot 9 (`ppv`) is an 8-byte
//!   pointer at `[sp + 0]`, matching `call_host_with_xmm` 8-byte Win64 stack
//!   slots directly on `aarch64-apple-darwin` without Darwin narrow-slot
//!   packing.
//! - Retail `shcore.dll` RVA `0x787e0`:
//!   1. `QueryInterface` on `placeholderState` for `IFilePlaceholderStateInternal`
//!      `{c8b34e60-6ee3-4881-9138-6b4fb6bfb461}` (RVA `0xa86b0`).
//!   2. Optional `QueryInterface` on `callback` for `IFilePlaceholderCallback`
//!      `{3bbe1335-5937-4ba2-b42e-93fc3d6227d9}` (RVA `0xa86e0`).
//!   3. `QueryInterface` on `remoteStream` for `IStreamWithReadAtPosition`
//!      `{ae9d26fb-2297-4a4a-9930-5e4d91f29882}` (RVA `0xa8690`).
//!   4. Packages params via `MakeAndInitialize<CRasFilePlaceholderParams>` (RVA
//!      `0x6e144`) and calls the shared opener at RVA `0x2f018`, which opens a
//!      local `IFileHandle` (`{5e0ebc87-bece-4f2a-8d36-3673758f6c55}`, RVA
//!      `0xa50d8`) and at RVA `0x2f415` invokes
//!      `CRasFilePlaceholderParams::UpdatePlaceholderInformationAndGetChunkMap`
//!      (RVA `0x763dc`), calling `IFilePlaceholderStateInternal` slot 3
//!      (`+0x18`): `UpdatePlaceholderInformationAndGetChunkMap(IFileHandle*,
//!      &IID_IFileChunkMap, void**)`.
//! - `IFileChunkMap` `{0095a475-f357-475c-a5b7-cb183e48a1be}` (RVA `0xa86f0`,
//!   implementation verified in `shell32.dll` vtable RVA `0x67a248`):
//!   - slot 3 (`+0x18`): `HRESULT GetFileSize(UINT64 *size)` (`shell32.dll` RVA `0x474970`)
//!   - slot 4 (`+0x20`): `HRESULT GetFileCompletionState(UINT32 *state)`
//!     (`shell32.dll` RVA `0x4748a0`; `2` = locally complete, verified at
//!     `shcore.dll` RVA `0x75dda` and `shell32.dll` RVA `0x474a5f`)
//!   - slot 6 (`+0x30`): `HRESULT GetFirstUncachedChunk(UINT64 offset, UINT64 len,
//!     UINT32 roundToChunkBoundaries, UINT64 *chunkOffset, UINT64 *chunkLength)`
//!     (`shell32.dll` RVA `0x4749e0`, called with `r9d = 1` for `flags == 0` at
//!     `shcore.dll` RVA `0x742bc` and `0x7780e`; `*chunkLength == 0` indicates
//!     no uncached chunks in `[0, len)`).
//!
//! # Scope & safety guarantees
//! - Strictly restricted to read-only (`accessMode == 0`), nontransacted
//!   (`transactionType == 0`), `callback == NULL`, `flags == 0`, live guest COM
//!   providers, and verified already-complete fully local regular files on fixed
//!   guest mounts (no symlinks, UNC, device paths, removable mounts, ADS,
//!   host/cloud hydration, or fake success).
//! - Pins the local file with an owned `File` opened via `openat(..., O_NOFOLLOW
//!   | O_NONBLOCK | O_CLOEXEC)` from the canonical fixed mount root with
//!   read/write/delete sharing via `reserve_guest_file_open`.
//! - Validates all guest COM vtable slots before every call, stages every GUID
//!   and callback output in a private `heap::ProcessView` frame, re-verifies the
//!   pinned file and mount identity after every guest callback, releases all
//!   guest COM interfaces and our reference to the temporary `IFileHandle` before
//!   publishing the real `IRandomAccessStream` through `heap::OutputSpan`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::ffi::{c_void, CString, OsString};
use std::fs::File;
use std::mem::size_of;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::ptr::{addr_of, addr_of_mut, copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_release, com_release, guid, qi_helper,
    register_host_vtable, register_vtable_once, ComObj, Guid, IID_IAgileObject, IID_IInspectable,
    IID_ISequentialStream, IID_IStream, IID_IUnknown,
};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::file::{
    guest_dos_target, meta_times, wrap_owned_fd_with_share, FileKind, FileShareLease,
};
use crate::kernel32::memory::{inaccessible, write_guest_io_bytes};
use crate::kernel32::threads::CloseHandle;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::coml2::STATSTG;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_storage::{
    IID_IClosable, IID_IInputStream, IID_IOutputStream, IID_IRandomAccessStream,
};
use crate::path::{
    absolute, device_name, fixed_mount_root, is_host_private_keystore_path, is_protected_fd,
    is_removable, is_unc_path, is_volume_guid_path, to_host,
};
use crate::types::{
    err, errno_to_win32, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    FILETIME, HANDLE, HRESULT, S_FALSE, S_OK,
};

type Object = *mut c_void;

// Verified COM IIDs from shcore.dll `.rdata` and shell32.dll.
const IID_IFILE_PLACEHOLDER_STATE_INTERNAL: Guid = guid("c8b34e60-6ee3-4881-9138-6b4fb6bfb461");
const IID_IFILE_CHUNK_MAP: Guid = guid("0095a475-f357-475c-a5b7-cb183e48a1be");
const IID_ISTREAM_WITH_READ_AT_POSITION: Guid = guid("ae9d26fb-2297-4a4a-9930-5e4d91f29882");

// Verified enum / mode constants.
const FILE_ACCESS_MODE_READ: u32 = 0;
const FILE_ACCESS_MODE_READ_WRITE: u32 = 1;
const TRANSACTION_TYPE_NONE: u32 = 0;
const TRANSACTION_TYPE_TRANSACTED: u32 = 1;
const PLACEHOLDER_FLAGS_DEFAULT: u32 = 0;
const PLACEHOLDER_FLAGS_MAX_KNOWN: u32 = 2;
/// `IFileChunkMap::GetFileCompletionState` locally complete value (`shcore.dll`
/// RVA `0x75dda`, `shell32.dll` RVA `0x474a5f`).
const FILE_COMPLETION_STATE_COMPLETE: u32 = 2;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_ALL: u32 = 7;
const STGM_READ: u32 = 0;
const STGM_SHARE_DENY_NONE: u32 = 0x40;
const STATFLAG_NONAME: u32 = 1;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const HRESULT_INVALID_DATA: HRESULT = 0x8007_000du32 as i32;
const HRESULT_NOT_SUPPORTED: HRESULT = 0x8007_0032u32 as i32;
const HRESULT_FILE_TOO_LARGE: HRESULT = 0x8007_00dfu32 as i32;
const HRESULT_FILE_INVALID: HRESULT = 0x8007_03eeu32 as i32;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;

const MAX_PATH_UNITS: usize = u16::MAX as usize / 2;
const MAX_PLACEHOLDER_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REENTRY_DEPTH: u32 = 8;
const MAX_ACTIVE_STAGED_FRAMES: usize = 64;
const STREAM_READ_CHUNK: usize = 64 * 1024;

// Confirm arg 9 (`ppv`) occupies an exact 8-byte stack slot on ARM64 Darwin.
const _: () = assert!(size_of::<*mut Object>() == 8);

static ACTIVE_STAGED_FRAMES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static PLACEHOLDER_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        PLACEHOLDER_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_REENTRY_DEPTH {
                return None;
            }
            depth.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        PLACEHOLDER_DEPTH.with(|depth| {
            if let Some(next) = depth.get().checked_sub(1) {
                depth.set(next);
            }
        });
    }
}

#[inline]
fn win32_error(code: u32) -> HRESULT {
    let signed = code as i32;
    if signed == 0 {
        E_FAIL
    } else if signed < 0 {
        signed
    } else {
        (0x8007_0000u32 | (code & 0xffff)) as HRESULT
    }
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, false).is_none())
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && inaccessible(addr, len, true).is_none())
}

unsafe fn read_checked_wide_z(ptr: *const u16, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() || max_units == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_units {
        let p = ptr.wrapping_add(i);
        if !readable_range(p as usize, size_of::<u16>()) {
            return None;
        }
        let ch = p.read_unaligned();
        if ch == 0 {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

fn is_supported_ras_iid(iid: Guid) -> bool {
    iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IRandomAccessStream
        || iid == IID_IInputStream
        || iid == IID_IOutputStream
        || iid == IID_IClosable
}

// ---------------------------------------------------------------------------
// Callback-safe staging via heap::ProcessView
// ---------------------------------------------------------------------------

#[repr(C)]
struct StagedPlaceholderBuf {
    iid_state: Guid,
    iid_remote: Guid,
    iid_chunk_map: Guid,
    state_iface: Object,
    remote_iface: Object,
    chunk_map: Object,
    reported_size: u64,
    completion_state: u32,
    _pad: u32,
    uncached_offset: u64,
    uncached_length: u64,
}

const _: () = assert!(size_of::<StagedPlaceholderBuf>() == 104);

struct StagedPlaceholderFrame {
    _view: ProcessView,
    raw: *mut StagedPlaceholderBuf,
}

impl StagedPlaceholderFrame {
    unsafe fn alloc(caller_out_addr: usize) -> Result<Self, HRESULT> {
        let mut cur = ACTIVE_STAGED_FRAMES.load(Ordering::Acquire);
        loop {
            if cur >= MAX_ACTIVE_STAGED_FRAMES {
                return Err(E_OUTOFMEMORY);
            }
            match ACTIVE_STAGED_FRAMES.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }

        let Some(view) = ProcessView::new(size_of::<StagedPlaceholderBuf>()) else {
            ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(E_OUTOFMEMORY);
        };
        let raw = view.as_ptr().cast::<StagedPlaceholderBuf>();
        let base = raw as usize;
        let len = size_of::<StagedPlaceholderBuf>();
        let out_end = caller_out_addr.saturating_add(size_of::<Object>());
        let stage_end = base.saturating_add(len);
        let overlaps_out = caller_out_addr < stage_end && base < out_end;
        if overlaps_out || !writable_range(base, len) {
            ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
            return Err(if overlaps_out {
                E_POINTER
            } else {
                E_OUTOFMEMORY
            });
        }
        Ok(Self { _view: view, raw })
    }

    #[inline]
    fn is_writable(&self) -> bool {
        writable_range(self.raw as usize, size_of::<StagedPlaceholderBuf>())
    }

    #[inline]
    unsafe fn stage_state_qi(&self) -> Result<(*const Guid, *mut Object), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let iid = addr_of_mut!((*self.raw).iid_state);
        let out = addr_of_mut!((*self.raw).state_iface);
        iid.write_unaligned(IID_IFILE_PLACEHOLDER_STATE_INTERNAL);
        out.write_unaligned(null_mut());
        Ok((iid.cast_const(), out))
    }

    #[inline]
    unsafe fn read_state_iface(&self) -> Result<Object, HRESULT> {
        let p = addr_of!((*self.raw).state_iface);
        if !readable_range(p as usize, size_of::<Object>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    #[inline]
    unsafe fn stage_remote_qi(&self) -> Result<(*const Guid, *mut Object), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let iid = addr_of_mut!((*self.raw).iid_remote);
        let out = addr_of_mut!((*self.raw).remote_iface);
        iid.write_unaligned(IID_ISTREAM_WITH_READ_AT_POSITION);
        out.write_unaligned(null_mut());
        Ok((iid.cast_const(), out))
    }

    #[inline]
    unsafe fn read_remote_iface(&self) -> Result<Object, HRESULT> {
        let p = addr_of!((*self.raw).remote_iface);
        if !readable_range(p as usize, size_of::<Object>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    #[inline]
    unsafe fn stage_chunk_map_call(&self) -> Result<(*const Guid, *mut Object), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let iid = addr_of_mut!((*self.raw).iid_chunk_map);
        let out = addr_of_mut!((*self.raw).chunk_map);
        iid.write_unaligned(IID_IFILE_CHUNK_MAP);
        out.write_unaligned(null_mut());
        Ok((iid.cast_const(), out))
    }

    #[inline]
    unsafe fn read_chunk_map(&self) -> Result<Object, HRESULT> {
        let p = addr_of!((*self.raw).chunk_map);
        if !readable_range(p as usize, size_of::<Object>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    #[inline]
    unsafe fn stage_file_size(&self) -> Result<*mut u64, HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let p = addr_of_mut!((*self.raw).reported_size);
        p.write_unaligned(u64::MAX);
        Ok(p)
    }

    #[inline]
    unsafe fn read_file_size(&self) -> Result<u64, HRESULT> {
        let p = addr_of!((*self.raw).reported_size);
        if !readable_range(p as usize, size_of::<u64>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    #[inline]
    unsafe fn stage_completion_state(&self) -> Result<*mut u32, HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let p = addr_of_mut!((*self.raw).completion_state);
        p.write_unaligned(0);
        Ok(p)
    }

    #[inline]
    unsafe fn read_completion_state(&self) -> Result<u32, HRESULT> {
        let p = addr_of!((*self.raw).completion_state);
        if !readable_range(p as usize, size_of::<u32>()) {
            return Err(E_POINTER);
        }
        Ok(p.read_unaligned())
    }

    #[inline]
    unsafe fn stage_uncached_chunk(&self) -> Result<(*mut u64, *mut u64), HRESULT> {
        if !self.is_writable() {
            return Err(E_POINTER);
        }
        let off = addr_of_mut!((*self.raw).uncached_offset);
        let len = addr_of_mut!((*self.raw).uncached_length);
        // Pre-zero offset and sentinel-fill length so a no-op S_OK provider fails.
        off.write_unaligned(0);
        len.write_unaligned(u64::MAX);
        Ok((off, len))
    }

    #[inline]
    unsafe fn read_uncached_chunk(&self) -> Result<(u64, u64), HRESULT> {
        let off = addr_of!((*self.raw).uncached_offset);
        let len = addr_of!((*self.raw).uncached_length);
        if !readable_range(off as usize, size_of::<u64>())
            || !readable_range(len as usize, size_of::<u64>())
        {
            return Err(E_POINTER);
        }
        Ok((off.read_unaligned(), len.read_unaligned()))
    }
}

impl Drop for StagedPlaceholderFrame {
    fn drop(&mut self) {
        ACTIVE_STAGED_FRAMES.fetch_sub(1, Ordering::AcqRel);
    }
}

// ---------------------------------------------------------------------------
// Safe guest COM validation and RAII guards
// ---------------------------------------------------------------------------

unsafe fn validate_com_method(obj: Object, slot: usize) -> Result<usize, HRESULT> {
    let target = validated_com_method(obj, slot)?;
    if let Some(loader) = crate::try_loader() {
        if let Some(owner) = loader.module_from_address(target) {
            if !loader.is_module_live(owner) {
                return Err(E_POINTER);
            }
        }
    }
    Ok(target)
}

unsafe fn safe_release_com(obj: Object) {
    if obj.is_null() {
        return;
    }
    if let Ok(release_method) = validate_com_method(obj, 2) {
        let _ = crate::call_guest8(release_method, obj as usize as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Captures a validated guest COM object's vtable pointer and optional owning
/// guest module identity, verifying both remain unchanged and live before
/// every method call and `Release`.
struct GuestComGuard {
    ptr: Object,
    vtable: usize,
    owner_module: Option<usize>,
}

impl GuestComGuard {
    unsafe fn capture(ptr: Object, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if ptr.is_null() || !readable_range(ptr as usize, size_of::<usize>()) {
            return Err(E_POINTER);
        }
        let vtable = ptr.cast::<usize>().read_unaligned();
        if vtable == 0 {
            return Err(E_POINTER);
        }
        let release_target = validate_com_method(ptr, 2)?;
        let owner_module = crate::try_loader().and_then(|l| l.module_from_address(release_target));
        let guard = Self {
            ptr,
            vtable,
            owner_module,
        };
        for &slot in required_slots {
            guard.method(slot)?;
        }
        Ok(guard)
    }

    #[inline]
    fn as_ptr(&self) -> Object {
        self.ptr
    }

    /// Re-verify the object's vtable identity, owning guest module liveness,
    /// and target slot before dispatching into guest code.
    unsafe fn method(&self, slot: usize) -> Result<usize, HRESULT> {
        if !readable_range(self.ptr as usize, size_of::<usize>()) {
            return Err(E_POINTER);
        }
        if self.ptr.cast::<usize>().read_unaligned() != self.vtable {
            return Err(E_POINTER);
        }
        if let Some(base) = self.owner_module {
            if let Some(loader) = crate::try_loader() {
                if !loader.is_module_live(base) {
                    return Err(E_POINTER);
                }
            }
        }
        validate_com_method(self.ptr, slot)
    }

    /// Re-verify object identity and required vtable slots after a callback.
    unsafe fn verify_slots(&self, slots: &[usize]) -> Result<(), HRESULT> {
        for &slot in slots {
            self.method(slot)?;
        }
        Ok(())
    }
}

impl Drop for GuestComGuard {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release_method) = self.method(2) {
                let _ = crate::call_guest8(
                    release_method,
                    self.ptr as usize as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fixed-mount, no-symlink, owned-handle file pinning & identity checks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
}

impl FileIdentity {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        }
    }
}

struct PinnedBacking {
    file: File,
    _lease: Arc<FileShareLease>,
    identity: FileIdentity,
    mount_root: PathBuf,
    rel_comps: Vec<OsString>,
    win_path: String,
    win_path_z: Vec<u16>,
}

fn map_errno(errno: i32, is_leaf: bool) -> u32 {
    match errno {
        libc::ELOOP => err::ERROR_ACCESS_DENIED,
        libc::EISDIR => err::ERROR_ACCESS_DENIED,
        libc::ENOENT => {
            if is_leaf {
                err::ERROR_FILE_NOT_FOUND
            } else {
                err::ERROR_PATH_NOT_FOUND
            }
        }
        libc::ENOTDIR => err::ERROR_PATH_NOT_FOUND,
        other => errno_to_win32(other),
    }
}

/// Walks `rel_comps` from `mount_root` strictly via `openat` + `O_NOFOLLOW`,
/// guaranteeing zero symlinks in intermediate directories or the target leaf.
unsafe fn open_regular_under_root(mount_root: &Path, rel_comps: &[OsString]) -> Result<File, u32> {
    if rel_comps.is_empty() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let root_c = CString::new(mount_root.as_os_str().as_bytes())
        .map_err(|_| err::ERROR_INVALID_NAME)?;
    let root_raw = libc::open(
        root_c.as_ptr(),
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
    );
    if root_raw < 0 {
        let e = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOENT);
        return Err(map_errno(e, false));
    }
    let mut dir_fd = OwnedFd::from_raw_fd(root_raw);

    let last_idx = rel_comps.len() - 1;
    for comp in &rel_comps[..last_idx] {
        let seg_c = CString::new(comp.as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
        let next_raw = libc::openat(
            dir_fd.as_raw_fd(),
            seg_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        );
        if next_raw < 0 {
            let e = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EACCES);
            // Darwin can report ENOTDIR for a symlink opened with both
            // O_DIRECTORY and O_NOFOLLOW. Distinguish it from a plain file
            // for the error code only; never retry the open following links.
            if e == libc::ENOTDIR {
                let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
                if libc::fstatat(
                    dir_fd.as_raw_fd(), seg_c.as_ptr(), stat.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW,
                ) == 0 && stat.assume_init().st_mode & libc::S_IFMT == libc::S_IFLNK {
                    return Err(err::ERROR_ACCESS_DENIED);
                }
            }
            return Err(map_errno(e, false));
        }
        dir_fd = OwnedFd::from_raw_fd(next_raw);
    }

    let leaf_c =
        CString::new(rel_comps[last_idx].as_bytes()).map_err(|_| err::ERROR_INVALID_NAME)?;
    let file_raw = libc::openat(
        dir_fd.as_raw_fd(),
        leaf_c.as_ptr(),
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
    );
    if file_raw < 0 {
        let e = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EACCES);
        return Err(map_errno(e, true));
    }
    Ok(File::from(OwnedFd::from_raw_fd(file_raw)))
}

fn validate_guest_drive_path(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_UNITS
        || raw.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
        || raw.starts_with(r"\\")
        || raw.starts_with("//")
        || is_unc_path(raw)
        || is_volume_guid_path(raw)
        || device_name(raw).is_some()
    {
        return Err(E_INVALIDARG);
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return Err(E_INVALIDARG);
    }
    if raw[3..].contains(':') {
        return Err(E_INVALIDARG);
    }

    let resolved = guest_dos_target(absolute(raw));
    let rbytes = resolved.as_bytes();
    if resolved.is_empty()
        || resolved.len() > MAX_PATH_UNITS
        || rbytes.iter().any(|&b| b == 0 || b < 0x20)
        || resolved.starts_with(r"\\")
        || resolved.starts_with("//")
        || is_unc_path(&resolved)
        || is_volume_guid_path(&resolved)
        || device_name(&resolved).is_some()
        || rbytes.len() < 3
        || !rbytes[0].is_ascii_alphabetic()
        || rbytes[1] != b':'
        || rbytes[2] != b'\\'
        || resolved[3..].contains(':')
    {
        return Err(E_INVALIDARG);
    }
    if is_removable(&resolved) {
        return Err(E_ACCESSDENIED);
    }
    Ok(resolved)
}

unsafe fn open_pinned_local_file(raw_units: &[u16]) -> Result<Arc<PinnedBacking>, HRESULT> {
    let raw = String::from_utf16(raw_units).map_err(|_| E_INVALIDARG)?;
    let resolved = validate_guest_drive_path(&raw)?;

    let mount_raw = fixed_mount_root(&resolved).ok_or(win32_error(err::ERROR_PATH_NOT_FOUND))?;
    if mount_raw.is_symlink() {
        return Err(E_ACCESSDENIED);
    }
    let mount_root = mount_raw
        .canonicalize()
        .map_err(|_| win32_error(err::ERROR_PATH_NOT_FOUND))?;
    if !mount_root.is_dir() {
        return Err(win32_error(err::ERROR_PATH_NOT_FOUND));
    }

    let host = to_host(&resolved).ok_or(win32_error(err::ERROR_PATH_NOT_FOUND))?;
    if is_host_private_keystore_path(&host) {
        return Err(E_ACCESSDENIED);
    }

    let rel = host.strip_prefix(&mount_raw).map_err(|_| E_ACCESSDENIED)?;
    let mut rel_comps = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => rel_comps.push(seg.to_os_string()),
            _ => return Err(E_ACCESSDENIED),
        }
    }
    if rel_comps.is_empty() {
        return Err(E_ACCESSDENIED);
    }

    let file = open_regular_under_root(&mount_root, &rel_comps).map_err(win32_error)?;
    if is_protected_fd(file.as_raw_fd()) {
        return Err(E_ACCESSDENIED);
    }

    let before = file.metadata().map_err(|_| E_ACCESSDENIED)?;
    if !before.is_file() {
        return Err(E_ACCESSDENIED);
    }
    if before.len() > MAX_PLACEHOLDER_FILE_BYTES {
        return Err(HRESULT_FILE_TOO_LARGE);
    }

    let canon_host = host.canonicalize().map_err(|_| E_ACCESSDENIED)?;
    if !canon_host.starts_with(&mount_root) || is_host_private_keystore_path(&canon_host) {
        return Err(E_ACCESSDENIED);
    }
    let canon_meta = std::fs::symlink_metadata(&canon_host).map_err(|_| E_ACCESSDENIED)?;
    if canon_meta.file_type().is_symlink()
        || !canon_meta.is_file()
        || (canon_meta.dev(), canon_meta.ino()) != (before.dev(), before.ino())
    {
        return Err(E_ACCESSDENIED);
    }

    // Acquire read-only share lease (and break any conflicting RH oplocks).
    let lease = super::reserve_guest_file_open(
        file.as_fd(),
        &canon_host,
        GENERIC_READ,
        FILE_SHARE_ALL,
    )
    .map_err(win32_error)?;

    // Re-stat the owned fd after share/oplock reservation.
    let after = file.metadata().map_err(|_| HRESULT_FILE_INVALID)?;
    if !after.is_file()
        || (after.dev(), after.ino()) != (before.dev(), before.ino())
        || is_protected_fd(file.as_raw_fd())
    {
        return Err(HRESULT_FILE_INVALID);
    }
    if after.len() > MAX_PLACEHOLDER_FILE_BYTES {
        return Err(HRESULT_FILE_TOO_LARGE);
    }

    let mut win_path_z: Vec<u16> = resolved.encode_utf16().collect();
    win_path_z.push(0);

    Ok(Arc::new(PinnedBacking {
        file,
        _lease: lease,
        identity: FileIdentity::from_meta(&after),
        mount_root,
        rel_comps,
        win_path: resolved,
        win_path_z,
    }))
}

/// Re-verifies that both the owned file descriptor and the fixed-mount path
/// still refer to the exact same unmutated, non-symlink regular file.
unsafe fn verify_pinned_identity(backing: &PinnedBacking) -> Result<(), HRESULT> {
    if is_protected_fd(backing.file.as_raw_fd()) {
        return Err(HRESULT_FILE_INVALID);
    }
    let cur_meta = backing.file.metadata().map_err(|_| HRESULT_FILE_INVALID)?;
    if !cur_meta.is_file() || FileIdentity::from_meta(&cur_meta) != backing.identity {
        return Err(HRESULT_FILE_INVALID);
    }

    let cur_mount = fixed_mount_root(&backing.win_path)
        .filter(|p| !p.is_symlink())
        .and_then(|p| p.canonicalize().ok())
        .ok_or(HRESULT_FILE_INVALID)?;
    if cur_mount != backing.mount_root || is_removable(&backing.win_path) {
        return Err(HRESULT_FILE_INVALID);
    }

    let reopened =
        open_regular_under_root(&backing.mount_root, &backing.rel_comps)
            .map_err(|_| HRESULT_FILE_INVALID)?;
    if is_protected_fd(reopened.as_raw_fd()) {
        return Err(HRESULT_FILE_INVALID);
    }
    let path_meta = reopened.metadata().map_err(|_| HRESULT_FILE_INVALID)?;
    if !path_meta.is_file() || FileIdentity::from_meta(&path_meta) != backing.identity {
        return Err(HRESULT_FILE_INVALID);
    }
    Ok(())
}

/// Fast fd-only identity check used on stream reads/stat after publication.
unsafe fn verify_backing_fd(backing: &PinnedBacking) -> Result<std::fs::Metadata, HRESULT> {
    if is_protected_fd(backing.file.as_raw_fd()) {
        return Err(HRESULT_FILE_INVALID);
    }
    let meta = backing.file.metadata().map_err(|_| HRESULT_FILE_INVALID)?;
    if !meta.is_file() || FileIdentity::from_meta(&meta) != backing.identity {
        return Err(HRESULT_FILE_INVALID);
    }
    Ok(meta)
}

// ---------------------------------------------------------------------------
// Read-only pread-backed IStream wrapping the exact pinned File + lease
// ---------------------------------------------------------------------------

struct PinnedReadOnlyStream {
    backing: Arc<PinnedBacking>,
    cursor: Mutex<u64>,
}

type PinnedStreamPtr = *mut ComObj<PinnedReadOnlyStream>;

unsafe extern "win64" fn pinned_qi(
    this: PinnedStreamPtr,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_IStream, IID_ISequentialStream])
}

unsafe extern "win64" fn pinned_read(
    this: PinnedStreamPtr,
    buf: *mut c_void,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    if !count.is_null() {
        if !writable_range(count as usize, size_of::<u32>()) {
            return STG_E_INVALIDPOINTER;
        }
        count.write_unaligned(0);
    }
    if size != 0 && (buf.is_null() || !writable_range(buf as usize, size as usize)) {
        return STG_E_INVALIDPOINTER;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let stream = ComObj::inner(this);
    if let Err(hr) = verify_backing_fd(&stream.backing) {
        return hr;
    }
    if size == 0 {
        return S_OK;
    }

    let mut cur = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let pos = *cur;
    let file_len = stream.backing.identity.len;
    if pos >= file_len {
        return S_FALSE;
    }
    let want = (file_len - pos).min(u64::from(size)) as usize;
    let mut scratch = vec![0u8; want.min(STREAM_READ_CHUNK)];
    let mut total = 0usize;
    while total < want {
        let step = (want - total).min(scratch.len());
        match stream
            .backing
            .file
            .read_at(&mut scratch[..step], pos + total as u64)
        {
            Ok(0) => break,
            Ok(n) => {
                if write_guest_io_bytes(buf.cast::<u8>().wrapping_add(total), &scratch[..n]).is_err()
                {
                    return STG_E_INVALIDPOINTER;
                }
                total += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return E_FAIL,
        }
    }
    *cur = pos + total as u64;
    if !count.is_null() {
        count.write_unaligned(total as u32);
    }
    if total as u32 == size {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn pinned_write(
    _this: PinnedStreamPtr,
    _buf: *const c_void,
    _size: u32,
    count: *mut u32,
) -> HRESULT {
    if !count.is_null() && writable_range(count as usize, size_of::<u32>()) {
        count.write_unaligned(0);
    }
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn pinned_seek(
    this: PinnedStreamPtr,
    distance: i64,
    origin: u32,
    out: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    if !out.is_null() && !writable_range(out as usize, size_of::<u64>()) {
        return STG_E_INVALIDPOINTER;
    }
    let stream = ComObj::inner(this);
    let mut cur = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let base: i128 = match origin {
        0 => 0,
        1 => i128::from(*cur),
        2 => i128::from(stream.backing.identity.len),
        _ => return STG_E_INVALIDFUNCTION,
    };
    let next = base + i128::from(distance);
    if next < 0 {
        return win32_error(err::ERROR_NEGATIVE_SEEK);
    }
    if next > i128::from(i64::MAX) {
        return STG_E_INVALIDFUNCTION;
    }
    *cur = next as u64;
    if !out.is_null() {
        out.write_unaligned(*cur);
    }
    S_OK
}

unsafe extern "win64" fn pinned_set_size(_this: PinnedStreamPtr, _size: u64) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn pinned_copy_to(
    _this: PinnedStreamPtr,
    _dest: Object,
    _size: u64,
    read_count: *mut u64,
    written_count: *mut u64,
) -> HRESULT {
    if !read_count.is_null() && writable_range(read_count as usize, size_of::<u64>()) {
        read_count.write_unaligned(0);
    }
    if !written_count.is_null() && writable_range(written_count as usize, size_of::<u64>()) {
        written_count.write_unaligned(0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn pinned_commit(_this: PinnedStreamPtr, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn pinned_revert(_this: PinnedStreamPtr) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn pinned_region(
    _this: PinnedStreamPtr,
    _offset: u64,
    _size: u64,
    _kind: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn pinned_stat(
    this: PinnedStreamPtr,
    out: *mut STATSTG,
    flags: u32,
) -> HRESULT {
    if out.is_null() || !writable_range(out as usize, size_of::<STATSTG>()) {
        return STG_E_INVALIDPOINTER;
    }
    if this.is_null() {
        return E_POINTER;
    }
    let stream = ComObj::inner(this);
    let meta = match verify_backing_fd(&stream.backing) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let times = meta_times(&meta);
    let mut name = null_mut();
    if flags & STATFLAG_NONAME == 0 {
        let byte_len = stream.backing.win_path_z.len() * size_of::<u16>();
        name = CoTaskMemAlloc(byte_len).cast::<u16>();
        if name.is_null() {
            return E_OUTOFMEMORY;
        }
        copy_nonoverlapping(
            stream.backing.win_path_z.as_ptr(),
            name,
            stream.backing.win_path_z.len(),
        );
    }
    out.write_unaligned(STATSTG {
        pwcs_name: name,
        ty: 2, // STGTY_STREAM
        cb_size: stream.backing.identity.len,
        mtime: FILETIME::from_u64(times.write),
        ctime: FILETIME::from_u64(times.create),
        atime: FILETIME::from_u64(times.access),
        grf_mode: STGM_READ | STGM_SHARE_DENY_NONE,
        ..STATSTG::default()
    });
    S_OK
}

unsafe extern "win64" fn pinned_clone(_this: PinnedStreamPtr, out: *mut Object) -> HRESULT {
    if !out.is_null() && writable_range(out as usize, size_of::<Object>()) {
        out.write_unaligned(null_mut());
    }
    E_NOTIMPL
}

static PINNED_STREAM_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

fn pinned_stream_vtable() -> *const usize {
    let ptr = register_vtable_once(&PINNED_STREAM_VTBL, || {
        [
            pinned_qi as *const () as usize,
            com_add_ref::<PinnedReadOnlyStream> as *const () as usize,
            com_release::<PinnedReadOnlyStream> as *const () as usize,
            pinned_read as *const () as usize,
            pinned_write as *const () as usize,
            pinned_seek as *const () as usize,
            pinned_set_size as *const () as usize,
            pinned_copy_to as *const () as usize,
            pinned_commit as *const () as usize,
            pinned_revert as *const () as usize,
            pinned_region as *const () as usize,
            pinned_region as *const () as usize,
            pinned_stat as *const () as usize,
            pinned_clone as *const () as usize,
        ]
    });
    unsafe { register_host_vtable(IID_IStream, ptr, 14) };
    ptr
}

unsafe fn create_pinned_random_access_stream(
    backing: Arc<PinnedBacking>,
    requested_iid: Guid,
) -> Result<Object, HRESULT> {
    let stream_obj: Object = ComObj::new(
        pinned_stream_vtable(),
        PinnedReadOnlyStream {
            backing,
            cursor: Mutex::new(0),
        },
    )
    .cast();
    let mut ras: Object = null_mut();
    let hr = super::CreateRandomAccessStreamOverStream(
        stream_obj,
        0,
        addr_of!(requested_iid),
        addr_of_mut!(ras),
    );
    // Release our local reference; `ras` retains the sole reference on success.
    com_call_release(stream_obj);
    if hr < 0 {
        return Err(hr);
    }
    if ras.is_null() {
        return Err(E_UNEXPECTED);
    }
    Ok(ras)
}

// ---------------------------------------------------------------------------
// SHCore #117 CreateRandomAccessStreamOnPlaceholderFile
// ---------------------------------------------------------------------------

/// `shcore.dll!#117` (`CreateRandomAccessStreamOnPlaceholderFile`).
///
/// Supports strictly read-only (`access_mode == 0`), nontransacted
/// (`transaction_type == 0`), `callback == NULL`, `flags == 0` opens backed by
/// a live guest placeholder state provider, live guest remote stream provider,
/// and a verified already-complete local file on a fixed guest mount.
pub(super) unsafe extern "win64" fn CreateRandomAccessStreamOnPlaceholderFile(
    file_path: *const u16,
    access_mode: u32,
    transaction_type: u32,
    remote_stream: Object,
    placeholder_state: Object,
    callback: Object,
    flags: u32,
    riid: *const Guid,
    ppv: *mut Object,
) -> HRESULT {
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<Object>(), writable_range)
    else {
        return E_POINTER;
    };
    let Some(_reentry) = ReentryGuard::enter() else {
        return E_FAIL;
    };

    // Snapshot caller inputs before guest callbacks, including aliases of ppv.
    let requested_iid = (!riid.is_null() && readable_range(riid as usize, size_of::<Guid>()))
        .then(|| riid.read_unaligned());
    let path_units = read_checked_wide_z(file_path, MAX_PATH_UNITS);

    // Enforce restricted scope before touching files or invoking guest COM.
    match access_mode {
        FILE_ACCESS_MODE_READ => {}
        FILE_ACCESS_MODE_READ_WRITE => return E_NOTIMPL,
        _ => return E_INVALIDARG,
    }
    match transaction_type {
        TRANSACTION_TYPE_NONE => {}
        TRANSACTION_TYPE_TRANSACTED => return E_NOTIMPL,
        _ => return E_INVALIDARG,
    }
    if !callback.is_null() {
        return E_NOTIMPL;
    }
    match flags {
        PLACEHOLDER_FLAGS_DEFAULT => {}
        1..=PLACEHOLDER_FLAGS_MAX_KNOWN => return E_NOTIMPL,
        _ => return E_INVALIDARG,
    }
    if remote_stream.is_null() || placeholder_state.is_null() {
        return E_POINTER;
    }

    let stage = match StagedPlaceholderFrame::alloc(ppv as usize) {
        Ok(frame) => frame,
        Err(hr) => return hr,
    };

    // 1. Validate & QI placeholder_state for IFilePlaceholderStateInternal.
    let state_qi_fn = match validate_com_method(placeholder_state, 0) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let (iid_state_arg, state_out_arg) = match stage.stage_state_qi() {
        Ok(args) => args,
        Err(hr) => return hr,
    };
    let hr_state = crate::call_guest8(
        state_qi_fn,
        placeholder_state as usize as u64,
        iid_state_arg as usize as u64,
        state_out_arg as usize as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let raw_state = match stage.read_state_iface() {
        Ok(p) => p,
        Err(hr) => return if hr_state < 0 { hr_state } else { hr },
    };
    if hr_state < 0 {
        return hr_state;
    }
    if raw_state.is_null() {
        return E_NOINTERFACE;
    }
    let state_guard = match GuestComGuard::capture(raw_state, &[0, 2, 3]) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    // 2. Validate & QI remote_stream for IStreamWithReadAtPosition.
    let remote_qi_fn = match validate_com_method(remote_stream, 0) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let (iid_remote_arg, remote_out_arg) = match stage.stage_remote_qi() {
        Ok(args) => args,
        Err(hr) => return hr,
    };
    let hr_remote = crate::call_guest8(
        remote_qi_fn,
        remote_stream as usize as u64,
        iid_remote_arg as usize as u64,
        remote_out_arg as usize as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let raw_remote = match stage.read_remote_iface() {
        Ok(p) => p,
        Err(hr) => return if hr_remote < 0 { hr_remote } else { hr },
    };
    if hr_remote < 0 {
        return hr_remote;
    }
    if raw_remote.is_null() {
        return E_NOINTERFACE;
    }
    let remote_guard = match GuestComGuard::capture(raw_remote, &[0, 2, 3]) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    // The provider QIs precede the first write to ppv (shcore RVA 0x2f04e).
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let (Some(requested_iid), Some(path_units)) = (requested_iid, path_units) else {
        return E_POINTER;
    };
    if !is_supported_ras_iid(requested_iid) {
        return E_NOINTERFACE;
    }
    // 3. Open & pin the local regular file under a fixed mount (no symlinks).
    let backing = match open_pinned_local_file(&path_units) {
        Ok(b) => b,
        Err(hr) => return hr,
    };

    // Provide an isolated duplicated read-only Win32 HANDLE wrapped in SHCore's
    // ManagedFileHandle (IFileHandle) for UpdatePlaceholderInformationAndGetChunkMap.
    let dup_file = match backing.file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            return win32_error(
                e.raw_os_error()
                    .map(errno_to_win32)
                    .unwrap_or(err::ERROR_ACCESS_DENIED),
            );
        }
    };
    let guest_handle: HANDLE = wrap_owned_fd_with_share(
        OwnedFd::from(dup_file),
        FileKind::Disk,
        backing.win_path.clone(),
        GENERIC_READ,
        Some(Arc::clone(&backing._lease)),
    );
    let file_handle_guard = match super::streams54::ProviderFile::new(guest_handle) {
        Ok(p) => p,
        Err(hr) => {
            CloseHandle(guest_handle);
            return hr;
        }
    };

    // 4. Invoke IFilePlaceholderStateInternal::UpdatePlaceholderInformationAndGetChunkMap
    //    (vtable slot 3: (IFileHandle*, REFIID, void**)).
    let update_fn = match state_guard.method(3) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let (iid_map_arg, map_out_arg) = match stage.stage_chunk_map_call() {
        Ok(args) => args,
        Err(hr) => return hr,
    };
    let hr_update = crate::call_guest8(
        update_fn,
        state_guard.as_ptr() as usize as u64,
        file_handle_guard.0 as usize as u64,
        iid_map_arg as usize as u64,
        map_out_arg as usize as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let raw_map = match stage.read_chunk_map() {
        Ok(p) => p,
        Err(hr) => return if hr_update < 0 { hr_update } else { hr },
    };
    if hr_update < 0 {
        return hr_update;
    }
    if let Err(hr) = verify_pinned_identity(&backing) {
        safe_release_com(raw_map);
        return hr;
    }
    if raw_map.is_null() {
        return E_UNEXPECTED;
    }
    let chunk_map_guard = match GuestComGuard::capture(raw_map, &[0, 2, 3, 4, 6]) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    // 5a. IFileChunkMap::GetFileSize(u64*) (slot 3) — must match actual bounded file.
    let get_size_fn = match chunk_map_guard.method(3) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let size_out_arg = match stage.stage_file_size() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr_size = crate::call_guest8(
        get_size_fn,
        chunk_map_guard.as_ptr() as usize as u64,
        size_out_arg as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if let Err(hr) = verify_pinned_identity(&backing) {
        return if hr_size < 0 { hr_size } else { hr };
    }
    if hr_size < 0 {
        return hr_size;
    }
    let reported_size = match stage.read_file_size() {
        Ok(sz) => sz,
        Err(hr) => return hr,
    };
    if reported_size > MAX_PLACEHOLDER_FILE_BYTES || reported_size != backing.identity.len {
        return HRESULT_INVALID_DATA;
    }

    // 5b. IFileChunkMap::GetFileCompletionState(u32*) (slot 4) — must be complete (2).
    let get_state_fn = match chunk_map_guard.method(4) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let comp_out_arg = match stage.stage_completion_state() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr_comp = crate::call_guest8(
        get_state_fn,
        chunk_map_guard.as_ptr() as usize as u64,
        comp_out_arg as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if let Err(hr) = verify_pinned_identity(&backing) {
        return if hr_comp < 0 { hr_comp } else { hr };
    }
    if hr_comp < 0 {
        return hr_comp;
    }
    let completion_state = match stage.read_completion_state() {
        Ok(st) => st,
        Err(hr) => return hr,
    };
    match completion_state {
        FILE_COMPLETION_STATE_COMPLETE => {}
        0 | 1 => return HRESULT_NOT_SUPPORTED,
        _ => return HRESULT_INVALID_DATA,
    }

    // 5c. IFileChunkMap::GetFirstUncachedChunk(0, len, 1, &off, &len) (slot 6)
    //     — must report zero uncached bytes across [0, file_len).
    let get_uncached_fn = match chunk_map_guard.method(6) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let (uncached_off_arg, uncached_len_arg) = match stage.stage_uncached_chunk() {
        Ok(args) => args,
        Err(hr) => return hr,
    };
    let hr_uncached = crate::call_guest8(
        get_uncached_fn,
        chunk_map_guard.as_ptr() as usize as u64,
        0,
        backing.identity.len,
        1,
        uncached_off_arg as usize as u64,
        uncached_len_arg as usize as u64,
        0,
        0,
    ) as HRESULT;
    if let Err(hr) = verify_pinned_identity(&backing) {
        return if hr_uncached < 0 { hr_uncached } else { hr };
    }
    if hr_uncached < 0 {
        return hr_uncached;
    }
    let (uncached_off, uncached_len) = match stage.read_uncached_chunk() {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if uncached_len == u64::MAX {
        return HRESULT_INVALID_DATA;
    }
    if uncached_len != 0 {
        return HRESULT_NOT_SUPPORTED;
    }
    if uncached_off != 0 {
        return HRESULT_INVALID_DATA;
    }

    // Verify all provider identities remain live before creating the stream.
    if let Err(hr) = chunk_map_guard.verify_slots(&[2, 3, 4, 6]) {
        return hr;
    }
    if let Err(hr) = remote_guard.verify_slots(&[2, 3]) {
        return hr;
    }
    if let Err(hr) = state_guard.verify_slots(&[2, 3]) {
        return hr;
    }

    // 6. Construct the real IRandomAccessStream backed by this exact pinned file.
    let ras = match create_pinned_random_access_stream(Arc::clone(&backing), requested_iid) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };

    // 7. Release guest COM interfaces and our temporary IFileHandle, and drop
    //    staging BEFORE publishing to caller `ppv`.
    drop(chunk_map_guard);
    drop(remote_guard);
    drop(state_guard);
    if !file_handle_guard.intact() {
        com_call_release(ras);
        return E_POINTER;
    }
    drop(file_handle_guard);
    drop(stage);

    // 8. Final identity verification after all guest Release callbacks returned.
    if let Err(hr) = verify_pinned_identity(&backing) {
        com_call_release(ras);
        return hr;
    }

    // 9. Publish atomically via OutputSpan (rejects freed/reprotected caller ppv).
    if !output.publish(None, || ppv.write_unaligned(ras)) {
        com_call_release(ras);
        return E_POINTER;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot_raw, ComPtr};
    use crate::kernel32::file::GetFileSizeEx;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::misc::windows_storage::{create_buffer, IID_IAsyncInfo, IID_IBufferByteAccess};
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, INVALID_HANDLE_VALUE};
    use std::sync::atomic::{AtomicBool, AtomicU32};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

    struct TestFixture {
        dir: PathBuf,
        mount: String,
        _scope: crate::path::tests::ScopedMountGuard,
    }

    impl TestFixture {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(1);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let leaf = format!("shcore-ph415-{tag}-{}-{n}-{now}", std::process::id());
            let dir = std::env::temp_dir().join(&leaf);
            std::fs::create_dir(&dir).unwrap();
            let mount = format!("S:\\{leaf}");
            let scope = crate::path::tests::scoped_mount_for_test(&mount, &dir);
            Self { dir, mount, _scope: scope }
        }

        fn write_file(&self, rel: &str, bytes: &[u8]) -> (PathBuf, Vec<u16>) {
            let host = self.dir.join(rel);
            if let Some(parent) = host.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&host, bytes).unwrap();
            let guest = format!("{}\\{}", self.mount, rel.replace('/', "\\"));
            (host, to_wide_z(&guest))
        }
    }

    impl Drop for TestFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    // -----------------------------------------------------------------------
    // Mock live COM providers for IStreamWithReadAtPosition,
    // IFilePlaceholderStateInternal, and IFileChunkMap.
    // -----------------------------------------------------------------------

    #[derive(Clone, Copy)]
    enum CallbackAction {
        None,
        MutateFile,
        SwapSymlink,
        FreePpvHeap,
        ProtectPpvReadOnly,
        ReenterSelf,
    }

    struct MockConfig {
        remote_qi_ok: bool,
        state_qi_ok: bool,
        update_hr: HRESULT,
        chunk_map_null: bool,
        reported_size: Option<u64>,
        completion_state: u32,
        uncached_offset: u64,
        uncached_length: u64,
        skip_writing_uncached: bool,
        inspect_file_handle: bool,
        action_in_update: CallbackAction,
        action_in_state: CallbackAction,
        action_in_release: CallbackAction,
        // Tracking fields populated during callbacks
        host_path: PathBuf,
        alt_host_path: PathBuf,
        guest_path_z: Vec<u16>,
        watched_ppv: AtomicUsize,
        hit_reentry_limit: Arc<AtomicBool>,
        reentry_calls: Arc<AtomicU32>,
        remote_read_calls: AtomicU32,
        state_qi_calls: AtomicU32,
        remote_qi_calls: AtomicU32,
        update_calls: AtomicU32,
        size_calls: AtomicU32,
        comp_calls: AtomicU32,
        uncached_calls: AtomicU32,
        handle_size_seen: Mutex<Option<i64>>,
        state_released: AtomicBool,
        remote_released: AtomicBool,
        chunk_map_released: AtomicBool,
        ppv_was_null_on_release: AtomicBool,
        staged_arg_distinct_from_ppv: AtomicBool,
    }

    impl MockConfig {
        fn complete(host_path: PathBuf, len: u64) -> Arc<Self> {
            Arc::new(Self {
                remote_qi_ok: true,
                state_qi_ok: true,
                update_hr: S_OK,
                chunk_map_null: false,
                reported_size: Some(len),
                completion_state: FILE_COMPLETION_STATE_COMPLETE,
                uncached_offset: 0,
                uncached_length: 0,
                skip_writing_uncached: false,
                inspect_file_handle: true,
                action_in_update: CallbackAction::None,
                action_in_state: CallbackAction::None,
                action_in_release: CallbackAction::None,
                host_path,
                alt_host_path: PathBuf::new(),
                guest_path_z: Vec::new(),
                watched_ppv: AtomicUsize::new(0),
                hit_reentry_limit: Arc::new(AtomicBool::new(false)),
                reentry_calls: Arc::new(AtomicU32::new(0)),
                remote_read_calls: AtomicU32::new(0),
                state_qi_calls: AtomicU32::new(0),
                remote_qi_calls: AtomicU32::new(0),
                update_calls: AtomicU32::new(0),
                size_calls: AtomicU32::new(0),
                comp_calls: AtomicU32::new(0),
                uncached_calls: AtomicU32::new(0),
                handle_size_seen: Mutex::new(None),
                state_released: AtomicBool::new(false),
                remote_released: AtomicBool::new(false),
                chunk_map_released: AtomicBool::new(false),
                ppv_was_null_on_release: AtomicBool::new(true),
                staged_arg_distinct_from_ppv: AtomicBool::new(true),
            })
        }

        unsafe fn run_action(&self, action: CallbackAction) {
            match action {
                CallbackAction::None => {}
                CallbackAction::MutateFile => {
                    let _ = std::fs::write(&self.host_path, b"MUTATED-BY-CALLBACK!");
                }
                CallbackAction::SwapSymlink => {
                    let _ = std::fs::remove_file(&self.host_path);
                    let _ = std::os::unix::fs::symlink(&self.alt_host_path, &self.host_path);
                }
                CallbackAction::FreePpvHeap => {
                    let ptr = self.watched_ppv.swap(0, Ordering::AcqRel) as *mut c_void;
                    if !ptr.is_null() {
                        HeapFree(GetProcessHeap(), 0, ptr);
                    }
                }
                CallbackAction::ProtectPpvReadOnly => {
                    let ptr = self.watched_ppv.load(Ordering::Acquire) as *mut c_void;
                    if !ptr.is_null() {
                        let mut old = 0u32;
                        let _ = VirtualProtect(ptr, 4096, PAGE_READONLY, &mut old);
                    }
                }
                CallbackAction::ReenterSelf => {
                    self.reentry_calls.fetch_add(1, Ordering::AcqRel);
                    let cfg = MockConfig::complete(self.host_path.clone(), 5);
                    let mut cfg_mut = Arc::try_unwrap(cfg).ok().unwrap();
                    cfg_mut.action_in_update = CallbackAction::ReenterSelf;
                    cfg_mut.guest_path_z = self.guest_path_z.clone();
                    cfg_mut.hit_reentry_limit = Arc::clone(&self.hit_reentry_limit);
                    cfg_mut.reentry_calls = Arc::clone(&self.reentry_calls);
                    let cfg = Arc::new(cfg_mut);
                    let remote = new_mock_remote(Arc::clone(&cfg));
                    let state = new_mock_state(Arc::clone(&cfg));
                    let mut out: Object = null_mut();
                    let hr = CreateRandomAccessStreamOnPlaceholderFile(
                        self.guest_path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    );
                    if !out.is_null() {
                        com_call_release(out);
                    }
                    com_call_release(state);
                    com_call_release(remote);
                    if hr == E_FAIL {
                        self.hit_reentry_limit.store(true, Ordering::Release);
                    }
                }
            }
        }
    }

    // -- Mock IStreamWithReadAtPosition --
    struct MockRemote {
        cfg: Arc<MockConfig>,
    }
    type MockRemotePtr = *mut ComObj<MockRemote>;

    unsafe extern "win64" fn mock_remote_qi(
        this: MockRemotePtr,
        riid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.cfg.remote_qi_calls.fetch_add(1, Ordering::AcqRel);
        if out as usize == inner.cfg.watched_ppv.load(Ordering::Acquire) {
            inner
                .cfg
                .staged_arg_distinct_from_ppv
                .store(false, Ordering::Release);
        }
        out.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || (inner.cfg.remote_qi_ok && iid == IID_ISTREAM_WITH_READ_AT_POSITION)
        {
            ComObj::add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_remote_release(this: MockRemotePtr) -> u32 {
        let inner = ComObj::inner(this);
        let watched = inner.cfg.watched_ppv.load(Ordering::Acquire) as *const Object;
        if !watched.is_null()
            && readable_range(watched as usize, size_of::<Object>())
            && !watched.read_unaligned().is_null()
        {
            inner
                .cfg
                .ppv_was_null_on_release
                .store(false, Ordering::Release);
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 2 {
            // Releasing the QI ref acquired by CreateRandomAccessStreamOnPlaceholderFile.
            inner.cfg.remote_released.store(true, Ordering::Release);
        }
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_remote_read_at_pos(
        this: MockRemotePtr,
        _pos: u64,
        _buf: *mut c_void,
        _cb: u32,
        _out: *mut u32,
    ) -> HRESULT {
        ComObj::inner(this)
            .cfg
            .remote_read_calls
            .fetch_add(1, Ordering::AcqRel);
        E_FAIL
    }

    fn mock_remote_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_remote_qi as *const () as usize,
                com_add_ref::<MockRemote> as *const () as usize,
                mock_remote_release as *const () as usize,
                mock_remote_read_at_pos as *const () as usize,
            ]
        })
    }

    fn new_mock_remote(cfg: Arc<MockConfig>) -> Object {
        ComObj::new(mock_remote_vtable(), MockRemote { cfg }).cast()
    }

    // -- Mock IFileChunkMap --
    struct MockChunkMap {
        cfg: Arc<MockConfig>,
    }
    type MockChunkMapPtr = *mut ComObj<MockChunkMap>;

    unsafe extern "win64" fn mock_map_qi(
        this: MockChunkMapPtr,
        riid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        qi_helper(this, riid, out, &[IID_IFILE_CHUNK_MAP])
    }

    unsafe extern "win64" fn mock_map_release(this: MockChunkMapPtr) -> u32 {
        let cfg = Arc::clone(&ComObj::inner(this).cfg);
        let watched = cfg.watched_ppv.load(Ordering::Acquire) as *const Object;
        if !watched.is_null()
            && readable_range(watched as usize, size_of::<Object>())
            && !watched.read_unaligned().is_null()
        {
            cfg.ppv_was_null_on_release.store(false, Ordering::Release);
        }
        let rem = ComObj::release(this);
        if rem == 0 {
            cfg.chunk_map_released.store(true, Ordering::Release);
            cfg.run_action(cfg.action_in_release);
        }
        rem
    }

    unsafe extern "win64" fn mock_map_get_size(this: MockChunkMapPtr, out: *mut u64) -> HRESULT {
        let cfg = &ComObj::inner(this).cfg;
        cfg.size_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(sz) = cfg.reported_size {
            out.write_unaligned(sz);
            S_OK
        } else {
            E_FAIL
        }
    }

    unsafe extern "win64" fn mock_map_get_state(this: MockChunkMapPtr, out: *mut u32) -> HRESULT {
        let cfg = &ComObj::inner(this).cfg;
        cfg.comp_calls.fetch_add(1, Ordering::AcqRel);
        out.write_unaligned(cfg.completion_state);
        cfg.run_action(cfg.action_in_state);
        S_OK
    }

    unsafe extern "win64" fn mock_map_set_state(_this: MockChunkMapPtr, _state: u32) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_map_get_first_uncached(
        this: MockChunkMapPtr,
        start: u64,
        _len: u64,
        round: u32,
        out_off: *mut u64,
        out_len: *mut u64,
    ) -> HRESULT {
        let cfg = &ComObj::inner(this).cfg;
        cfg.uncached_calls.fetch_add(1, Ordering::AcqRel);
        assert_eq!(start, 0);
        assert_eq!(round, 1);
        if !cfg.skip_writing_uncached {
            out_off.write_unaligned(cfg.uncached_offset);
            out_len.write_unaligned(cfg.uncached_length);
        }
        S_OK
    }

    fn mock_map_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_map_qi as *const () as usize,
                com_add_ref::<MockChunkMap> as *const () as usize,
                mock_map_release as *const () as usize,
                mock_map_get_size as *const () as usize,
                mock_map_get_state as *const () as usize,
                mock_map_set_state as *const () as usize,
                mock_map_get_first_uncached as *const () as usize,
            ]
        })
    }

    // -- Mock IFilePlaceholderStateInternal --
    struct MockState {
        cfg: Arc<MockConfig>,
    }
    type MockStatePtr = *mut ComObj<MockState>;

    unsafe extern "win64" fn mock_state_qi(
        this: MockStatePtr,
        riid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.cfg.state_qi_calls.fetch_add(1, Ordering::AcqRel);
        if out as usize == inner.cfg.watched_ppv.load(Ordering::Acquire) {
            inner
                .cfg
                .staged_arg_distinct_from_ppv
                .store(false, Ordering::Release);
        }
        out.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown
            || (inner.cfg.state_qi_ok && iid == IID_IFILE_PLACEHOLDER_STATE_INTERNAL)
        {
            ComObj::add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_state_release(this: MockStatePtr) -> u32 {
        let inner = ComObj::inner(this);
        let watched = inner.cfg.watched_ppv.load(Ordering::Acquire) as *const Object;
        if !watched.is_null()
            && readable_range(watched as usize, size_of::<Object>())
            && !watched.read_unaligned().is_null()
        {
            inner
                .cfg
                .ppv_was_null_on_release
                .store(false, Ordering::Release);
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 2 {
            inner.cfg.state_released.store(true, Ordering::Release);
        }
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_state_update(
        this: MockStatePtr,
        file_handle: Object,
        riid: *const Guid,
        out: *mut Object,
    ) -> HRESULT {
        let cfg = &ComObj::inner(this).cfg;
        cfg.update_calls.fetch_add(1, Ordering::AcqRel);
        out.write_unaligned(null_mut());
        assert_eq!(riid.read_unaligned(), IID_IFILE_CHUNK_MAP);

        if cfg.inspect_file_handle && !file_handle.is_null() {
            let mut h: HANDLE = INVALID_HANDLE_VALUE;
            let hr_lock = com_call_slot_raw(file_handle, 3, &[addr_of_mut!(h) as u64]).unwrap()
                as HRESULT;
            assert_eq!(hr_lock, S_OK);
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let mut sz = -1i64;
            assert_ne!(GetFileSizeEx(h, &mut sz), FALSE);
            *cfg.handle_size_seen.lock().unwrap() = Some(sz);
            let hr_unlock = com_call_slot_raw(file_handle, 4, &[]).unwrap() as HRESULT;
            assert_eq!(hr_unlock, S_OK);
        }

        cfg.run_action(cfg.action_in_update);
        if cfg.update_hr < 0 {
            return cfg.update_hr;
        }
        if !cfg.chunk_map_null {
            let map: Object =
                ComObj::new(mock_map_vtable(), MockChunkMap { cfg: Arc::clone(cfg) }).cast();
            out.write_unaligned(map);
        }
        S_OK
    }

    fn mock_state_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_state_qi as *const () as usize,
                com_add_ref::<MockState> as *const () as usize,
                mock_state_release as *const () as usize,
                mock_state_update as *const () as usize,
            ]
        })
    }

    fn new_mock_state(cfg: Arc<MockConfig>) -> Object {
        ComObj::new(mock_state_vtable(), MockState { cfg }).cast()
    }

    /// Reads up to `count` bytes from an `IInputStream` via `ReadAsync`.
    unsafe fn read_input_stream(input: Object, count: u32) -> Result<Vec<u8>, HRESULT> {
        let cap = count.max(1);
        let buf = ComPtr::from_raw(create_buffer(cap, &[])?).unwrap();
        let mut op_raw: Object = null_mut();
        let hr = com_call_slot_raw(
            input,
            6,
            &[
                buf.as_usize() as u64,
                u64::from(count),
                0,
                addr_of_mut!(op_raw) as u64,
            ],
        )
        .unwrap() as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let op = ComPtr::from_raw(op_raw).unwrap();
        let info = op.query_interface(&IID_IAsyncInfo)?;
        let mut status = 0i32;
        assert_eq!(
            com_call_slot_raw(info.as_ptr(), 7, &[addr_of_mut!(status) as u64]).unwrap() as HRESULT,
            S_OK
        );
        if status == 3 {
            let mut err_hr = E_FAIL;
            assert_eq!(
                com_call_slot_raw(info.as_ptr(), 8, &[addr_of_mut!(err_hr) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            return Err(err_hr);
        }
        assert_eq!(status, 1);
        let mut res_buf: Object = null_mut();
        let hr_res =
            com_call_slot_raw(op.as_ptr(), 10, &[addr_of_mut!(res_buf) as u64]).unwrap() as HRESULT;
        if hr_res < 0 {
            return Err(hr_res);
        }
        let res = ComPtr::from_raw(res_buf).unwrap();
        let mut got_len = 0u32;
        assert_eq!(
            com_call_slot_raw(res.as_ptr(), 7, &[addr_of_mut!(got_len) as u64]).unwrap() as HRESULT,
            S_OK
        );
        if got_len == 0 {
            return Ok(Vec::new());
        }
        let access = res.query_interface(&IID_IBufferByteAccess)?;
        let mut ptr: *mut u8 = null_mut();
        assert_eq!(
            com_call_slot_raw(access.as_ptr(), 3, &[addr_of_mut!(ptr) as u64]).unwrap() as HRESULT,
            S_OK
        );
        Ok(std::slice::from_raw_parts(ptr, got_len as usize).to_vec())
    }

    #[test]
    fn nine_arg_abi_and_complete_local_placeholder_stream_reads() {
        unsafe {
            let fx = TestFixture::new("ok");
            let payload: Vec<u8> = (0..4096).map(|i| ((i * 37) & 0xff) as u8).collect();
            let (host, path_z) = fx.write_file("sub/placeholder.bin", &payload);

            let cfg = MockConfig::complete(host, payload.len() as u64);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));

            let mut out: Object = std::ptr::dangling_mut::<u8>().cast();
            cfg.watched_ppv
                .store(addr_of_mut!(out) as usize, Ordering::Release);

            // Dispatch via 9-slot Win64 helper to exercise slot 9 (`ppv`) ABI.
            let hr = crate::call_guest9(
                CreateRandomAccessStreamOnPlaceholderFile as *const () as usize,
                [
                    path_z.as_ptr() as u64,
                    0,
                    0,
                    remote as usize as u64,
                    state as usize as u64,
                    0,
                    0,
                    &IID_IRandomAccessStream as *const Guid as u64,
                    addr_of_mut!(out) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!out.is_null());

            // Verify real COM calls, staging separation, release-before-publication,
            // and zero remote reads.
            assert_eq!(cfg.state_qi_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.remote_qi_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.update_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.size_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.comp_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.uncached_calls.load(Ordering::Acquire), 1);
            assert_eq!(cfg.remote_read_calls.load(Ordering::Acquire), 0);
            assert_eq!(*cfg.handle_size_seen.lock().unwrap(), Some(payload.len() as i64));
            assert!(cfg.state_released.load(Ordering::Acquire));
            assert!(cfg.remote_released.load(Ordering::Acquire));
            assert!(cfg.chunk_map_released.load(Ordering::Acquire));
            assert!(cfg.ppv_was_null_on_release.load(Ordering::Acquire));
            assert!(cfg.staged_arg_distinct_from_ppv.load(Ordering::Acquire));

            // Exercise the returned IRandomAccessStream.
            let ras = ComPtr::from_raw(out).unwrap();
            let mut size = 0u64;
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 6, &[addr_of_mut!(size) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(size, payload.len() as u64);

            let mut can_read = 0u8;
            let mut can_write = 1u8;
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 13, &[addr_of_mut!(can_read) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 14, &[addr_of_mut!(can_write) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!((can_read, can_write), (1, 0));

            // Mutating operations must fail with E_ACCESSDENIED.
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 7, &[128]).unwrap() as HRESULT,
                E_ACCESSDENIED
            );
            let mut out_stream: Object = null_mut();
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 9, &[0, addr_of_mut!(out_stream) as u64]).unwrap()
                    as HRESULT,
                E_ACCESSDENIED
            );
            assert!(out_stream.is_null());

            // Read full contents through IInputStream.
            let input = ras.query_interface(&IID_IInputStream).unwrap();
            let first = read_input_stream(input.as_ptr(), 1024).unwrap();
            assert_eq!(first, &payload[..1024]);

            // Seek and read tail.
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 11, &[3000]).unwrap() as HRESULT,
                S_OK
            );
            let tail = read_input_stream(input.as_ptr(), 2048).unwrap();
            assert_eq!(tail, &payload[3000..]);

            // GetInputStreamAt reads from exact offset independently.
            let mut at_raw: Object = null_mut();
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 8, &[512, addr_of_mut!(at_raw) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            let at = ComPtr::from_raw(at_raw).unwrap();
            let slice = read_input_stream(at.as_ptr(), 256).unwrap();
            assert_eq!(slice, &payload[512..768]);

            // Close cleanly.
            let closable = ras.query_interface(&IID_IClosable).unwrap();
            assert_eq!(com_call_slot_raw(closable.as_ptr(), 6, &[]).unwrap() as HRESULT, S_OK);
            drop(at);
            drop(closable);
            drop(input);
            drop(ras);

            com_call_release(state);
            com_call_release(remote);
        }
    }

    #[test]
    fn zero_byte_complete_placeholder_succeeds() {
        unsafe {
            let fx = TestFixture::new("empty");
            let (host, path_z) = fx.write_file("empty.bin", &[]);
            let cfg = MockConfig::complete(host, 0);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));
            let mut out: Object = null_mut();
            let hr = CreateRandomAccessStreamOnPlaceholderFile(
                path_z.as_ptr(),
                0,
                0,
                remote,
                state,
                null_mut(),
                0,
                &IID_IRandomAccessStream,
                &mut out,
            );
            assert_eq!(hr, S_OK);
            let ras = ComPtr::from_raw(out).unwrap();
            let mut size = 99u64;
            assert_eq!(
                com_call_slot_raw(ras.as_ptr(), 6, &[addr_of_mut!(size) as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(size, 0);
            let input = ras.query_interface(&IID_IInputStream).unwrap();
            assert_eq!(read_input_stream(input.as_ptr(), 16).unwrap(), Vec::<u8>::new());
            drop(input);
            drop(ras);
            com_call_release(state);
            com_call_release(remote);
        }
    }

    #[test]
    fn invalid_arguments_do_not_reach_the_placeholder_update() {
        unsafe {
            let fx = TestFixture::new("args");
            let (host, path_z) = fx.write_file("file.bin", b"hello");
            let cfg = MockConfig::complete(host, 5);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));
            let mut out: Object = null_mut();

            // Null ppv -> E_POINTER
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    null_mut(),
                ),
                E_POINTER
            );
            // Null riid / path / remote / state -> E_POINTER
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    std::ptr::null(),
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    std::ptr::null(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    null_mut(),
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    null_mut(),
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_POINTER
            );
            // ReadWrite -> E_NOTIMPL; invalid access_mode -> E_INVALIDARG
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    1,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_NOTIMPL
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    2,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_INVALIDARG
            );
            // Transacted -> E_NOTIMPL; invalid transaction -> E_INVALIDARG
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    1,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_NOTIMPL
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    9,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_INVALIDARG
            );
            // Non-null callback -> E_NOTIMPL
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    remote,
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_NOTIMPL
            );
            // Non-zero flags -> E_NOTIMPL (1, 2) / E_INVALIDARG (>2)
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    1,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_NOTIMPL
            );
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    7,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                E_INVALIDARG
            );
            // Unsupported output IID -> E_NOINTERFACE
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IStream,
                    &mut out,
                ),
                E_NOINTERFACE
            );

            assert_eq!(cfg.state_qi_calls.load(Ordering::Acquire), 3);
            assert_eq!(cfg.remote_qi_calls.load(Ordering::Acquire), 3);
            assert_eq!(cfg.update_calls.load(Ordering::Acquire), 0);

            com_call_release(state);
            com_call_release(remote);
        }
    }

    #[test]
    fn rejects_unhydrated_mismatched_and_invalid_providers() {
        unsafe {
            let fx = TestFixture::new("unhydrated");
            let (host, path_z) = fx.write_file("local.bin", b"0123456789");

            // Case 1: completion state 1 (partial/unhydrated)
            {
                let mut c = Arc::try_unwrap(MockConfig::complete(host.clone(), 10)).ok().unwrap();
                c.completion_state = 1;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_NOT_SUPPORTED
                );
                assert!(out.is_null());
                assert!(cfg.chunk_map_released.load(Ordering::Acquire));
                assert!(cfg.state_released.load(Ordering::Acquire));
                assert!(cfg.remote_released.load(Ordering::Acquire));
                com_call_release(state);
                com_call_release(remote);
            }

            // Case 2: completion state 2 but GetFirstUncachedChunk reports uncached bytes
            {
                let mut c = Arc::try_unwrap(MockConfig::complete(host.clone(), 10)).ok().unwrap();
                c.uncached_offset = 4;
                c.uncached_length = 6;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_NOT_SUPPORTED
                );
                assert!(out.is_null());
                com_call_release(state);
                com_call_release(remote);
            }

            // Case 3: GetFirstUncachedChunk returns S_OK without writing output (sentinel check)
            {
                let mut c = Arc::try_unwrap(MockConfig::complete(host.clone(), 10)).ok().unwrap();
                c.skip_writing_uncached = true;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_INVALID_DATA
                );
                assert!(out.is_null());
                com_call_release(state);
                com_call_release(remote);
            }

            // Case 4: GetFileSize mismatches actual local file size
            {
                let cfg = MockConfig::complete(host.clone(), 11);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_INVALID_DATA
                );
                assert!(out.is_null());
                com_call_release(state);
                com_call_release(remote);
            }

            // Case 5: remote fails QI for IStreamWithReadAtPosition
            {
                let mut c = Arc::try_unwrap(MockConfig::complete(host, 10)).ok().unwrap();
                c.remote_qi_ok = false;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    E_NOINTERFACE
                );
                assert!(out.is_null());
                assert!(cfg.state_released.load(Ordering::Acquire));
                com_call_release(state);
                com_call_release(remote);
            }
        }
    }

    #[test]
    fn rejects_symlinks_unc_device_ads_and_directories() {
        unsafe {
            let fx = TestFixture::new("paths");
            let (real_host, _) = fx.write_file("real.bin", b"real");

            // Leaf symlink
            let leaf_sym = fx.dir.join("leaf-link.bin");
            std::os::unix::fs::symlink(&real_host, &leaf_sym).unwrap();
            let leaf_guest = to_wide_z(&format!("{}\\leaf-link.bin", fx.mount));

            // Directory symlink
            let real_sub = fx.dir.join("real-sub");
            std::fs::create_dir(&real_sub).unwrap();
            std::fs::write(real_sub.join("inside.bin"), b"real").unwrap();
            let dir_sym = fx.dir.join("dir-link");
            std::os::unix::fs::symlink(&real_sub, &dir_sym).unwrap();
            let dir_sym_guest = to_wide_z(&format!("{}\\dir-link\\inside.bin", fx.mount));
            let nested = format!("{}\\nested", fx.mount);
            let _nested = crate::path::tests::scoped_mount_for_test(&nested, &dir_sym);
            let root_sym_guest = to_wide_z(&format!("{nested}\\inside.bin"));
            let not_dir = to_wide_z(&format!("{}\\real.bin\\inside.bin", fx.mount));

            let dir_guest = to_wide_z(&format!("{}\\real-sub", fx.mount));
            let unc_guest = to_wide_z(r"\\server\share\file.bin");
            let dev_guest = to_wide_z(r"\\.\C:\file.bin");
            let ads_guest = to_wide_z(&format!("{}\\real.bin:stream", fx.mount));
            let rel_guest = to_wide_z(r"relative\real.bin");

            let cfg = MockConfig::complete(real_host, 4);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));

            for (bad_path, expected) in [
                (&leaf_guest, E_ACCESSDENIED),
                (&dir_sym_guest, E_ACCESSDENIED),
                (&root_sym_guest, E_ACCESSDENIED),
                (&not_dir, win32_error(err::ERROR_PATH_NOT_FOUND)),
                (&dir_guest, E_ACCESSDENIED),
                (&unc_guest, E_INVALIDARG),
                (&dev_guest, E_INVALIDARG),
                (&ads_guest, E_INVALIDARG),
                (&rel_guest, E_INVALIDARG),
            ] {
                let mut out: Object = std::ptr::dangling_mut::<u8>().cast();
                let hr = CreateRandomAccessStreamOnPlaceholderFile(
                    bad_path.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                );
                assert_eq!(hr, expected, "{}", String::from_utf16_lossy(bad_path));
                assert!(out.is_null());
            }

            // Removable drive mount must be rejected (fixed-mount pinning only).
            let media = crate::path::tests::temp_mount("R:\\");
            std::fs::write(media.root.join("rem.bin"), b"real").unwrap();
            crate::path::add_mount_spec(&format!("removable:R:\\={}", media.root.display())).unwrap();
            let rem_guest = to_wide_z("R:\\rem.bin");
            let mut rem_out: Object = std::ptr::dangling_mut::<u8>().cast();
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    rem_guest.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut rem_out,
                ),
                E_ACCESSDENIED
            );
            assert!(rem_out.is_null());

            com_call_release(state);
            com_call_release(remote);
        }
    }

    #[test]
    fn detects_file_mutation_and_symlink_swap_during_callbacks_and_release() {
        unsafe {
            // 1. Mutate file during UpdatePlaceholderInformationAndGetChunkMap
            {
                let fx = TestFixture::new("mutate-update");
                let (host, path_z) = fx.write_file("a.bin", b"12345");
                let mut c = Arc::try_unwrap(MockConfig::complete(host, 5)).ok().unwrap();
                c.action_in_update = CallbackAction::MutateFile;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_FILE_INVALID
                );
                assert!(out.is_null());
                com_call_release(state);
                com_call_release(remote);
            }

            // 2. Replace file with symlink during chunk_map::Release (before publication)
            {
                let fx = TestFixture::new("swap-release");
                let (host, path_z) = fx.write_file("b.bin", b"12345");
                let (alt, _) = fx.write_file("alt.bin", b"12345");
                let mut c = Arc::try_unwrap(MockConfig::complete(host, 5)).ok().unwrap();
                c.alt_host_path = alt;
                c.action_in_release = CallbackAction::SwapSymlink;
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));
                let mut out: Object = null_mut();
                assert_eq!(
                    CreateRandomAccessStreamOnPlaceholderFile(
                        path_z.as_ptr(),
                        0,
                        0,
                        remote,
                        state,
                        null_mut(),
                        0,
                        &IID_IRandomAccessStream,
                        &mut out,
                    ),
                    HRESULT_FILE_INVALID
                );
                assert!(out.is_null());
                com_call_release(state);
                com_call_release(remote);
            }
        }
    }

    #[test]
    fn output_span_rejects_freed_heap_and_read_only_ppv_during_callback() {
        unsafe {
            // 1. Caller ppv freed from process heap during GetFileCompletionState
            {
                let fx = TestFixture::new("free-ppv");
                let (host, path_z) = fx.write_file("c.bin", b"abcde");
                let heap = GetProcessHeap();
                let ppv = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<Object>()).cast::<Object>();
                assert!(!ppv.is_null());

                let mut c = Arc::try_unwrap(MockConfig::complete(host, 5)).ok().unwrap();
                c.action_in_state = CallbackAction::FreePpvHeap;
                c.watched_ppv.store(ppv as usize, Ordering::Release);
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));

                let hr = CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    ppv,
                );
                assert_eq!(hr, E_POINTER);
                com_call_release(state);
                com_call_release(remote);
            }

            // 2. Caller ppv page flipped to PAGE_READONLY during callback
            {
                let fx = TestFixture::new("ro-ppv");
                let (host, path_z) = fx.write_file("d.bin", b"abcde");
                let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                assert!(!page.is_null());
                let ppv = page.cast::<Object>();

                let mut c = Arc::try_unwrap(MockConfig::complete(host, 5)).ok().unwrap();
                c.action_in_state = CallbackAction::ProtectPpvReadOnly;
                c.watched_ppv.store(ppv as usize, Ordering::Release);
                let cfg = Arc::new(c);
                let remote = new_mock_remote(Arc::clone(&cfg));
                let state = new_mock_state(Arc::clone(&cfg));

                let hr = CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    ppv,
                );
                assert_eq!(hr, E_POINTER);
                assert!(ppv.read_unaligned().is_null());
                let _ = VirtualFree(page, 0, MEM_RELEASE);
                com_call_release(state);
                com_call_release(remote);
            }
        }
    }

    #[test]
    fn rejects_non_executable_and_zero_slot_com_vtables() {
        unsafe {
            let fx = TestFixture::new("bad-com");
            let (host, path_z) = fx.write_file("e.bin", b"abcde");
            let cfg = MockConfig::complete(host, 5);
            let remote = new_mock_remote(Arc::clone(&cfg));

            // Non-executable RW heap page masquerading as a COM method pointer
            let rw_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!rw_page.is_null());
            let bad_vtbl: [usize; 4] = [rw_page as usize, 0, 0, 0];
            let mut bad_obj: *const usize = bad_vtbl.as_ptr();
            let mut out: Object = null_mut();
            let hr = CreateRandomAccessStreamOnPlaceholderFile(
                path_z.as_ptr(),
                0,
                0,
                remote,
                addr_of_mut!(bad_obj).cast(),
                null_mut(),
                0,
                &IID_IRandomAccessStream,
                &mut out,
            );
            assert_eq!(hr, E_POINTER);
            assert!(out.is_null());

            // Zero slot 0 -> E_NOTIMPL
            let zero_vtbl: [usize; 4] = [0; 4];
            let mut zero_obj: *const usize = zero_vtbl.as_ptr();
            let hr2 = CreateRandomAccessStreamOnPlaceholderFile(
                path_z.as_ptr(),
                0,
                0,
                remote,
                addr_of_mut!(zero_obj).cast(),
                null_mut(),
                0,
                &IID_IRandomAccessStream,
                &mut out,
            );
            assert_eq!(hr2, E_NOTIMPL);
            assert!(out.is_null());

            let _ = VirtualFree(rw_page, 0, MEM_RELEASE);
            com_call_release(remote);
        }
    }

    #[test]
    fn detects_post_open_backing_mutation_on_stream_read() {
        unsafe {
            let fx = TestFixture::new("post-mutate");
            let (host, path_z) = fx.write_file("f.bin", b"original-bytes");
            let cfg = MockConfig::complete(host.clone(), 14);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));
            let mut out: Object = null_mut();
            assert_eq!(
                CreateRandomAccessStreamOnPlaceholderFile(
                    path_z.as_ptr(),
                    0,
                    0,
                    remote,
                    state,
                    null_mut(),
                    0,
                    &IID_IRandomAccessStream,
                    &mut out,
                ),
                S_OK
            );
            let ras = ComPtr::from_raw(out).unwrap();
            let input = ras.query_interface(&IID_IInputStream).unwrap();

            // External host modification after open must invalidate reads.
            std::fs::write(&host, b"changed-length-bytes!").unwrap();
            assert_eq!(read_input_stream(input.as_ptr(), 14), Err(HRESULT_FILE_INVALID));

            drop(input);
            drop(ras);
            com_call_release(state);
            com_call_release(remote);
        }
    }

    #[test]
    fn bounds_reentrant_callback_depth() {
        unsafe {
            let fx = TestFixture::new("reentry");
            let (host, path_z) = fx.write_file("g.bin", b"12345");
            let mut c = Arc::try_unwrap(MockConfig::complete(host, 5)).ok().unwrap();
            c.action_in_update = CallbackAction::ReenterSelf;
            c.guest_path_z = path_z.clone();
            let cfg = Arc::new(c);
            let remote = new_mock_remote(Arc::clone(&cfg));
            let state = new_mock_state(Arc::clone(&cfg));
            let mut out: Object = null_mut();

            let hr = CreateRandomAccessStreamOnPlaceholderFile(
                path_z.as_ptr(),
                0,
                0,
                remote,
                state,
                null_mut(),
                0,
                &IID_IRandomAccessStream,
                &mut out,
            );
            assert_eq!(hr, S_OK);
            assert!(!out.is_null());
            assert!(cfg.hit_reentry_limit.load(Ordering::Acquire));
            assert_eq!(cfg.reentry_calls.load(Ordering::Acquire), MAX_REENTRY_DEPTH);
            com_call_release(out);
            com_call_release(state);
            com_call_release(remote);
        }
    }
}
