//! Retail-verified guest-local Media Foundation byte cache file
//! (`mf.dll!MFCreateByteCacheFile` -> `mfnetcore.dll!MFCreateByteCacheFile`).
//!
//! # Static factual ABI evidence
//! Independently verified statically against retail AMD64 `mf.dll`
//! `10.0.14393.0` (`ImageBase 0x180000000`, SHA-256
//! `8d675919bdffa5bbd4f462e922391b9cdbc3be58be89e31ac0e430ef65832e31`) and
//! retail AMD64 `mfnetcore.dll` `10.0.14393.0` (`ImageBase 0x180000000`,
//! SHA-256 `0eb20d944debcb5daf76cc0103bd0f142dbb76cd735aa46ef88e460f654831e3`):
//! - `mf.dll` ord `#29` (RVA `0x3c630`) delay-loads
//!   `mfnetcore.dll!MFCreateByteCacheFile` (ord `#7`, RVA `0xab780`).
//! - `HRESULT WINAPI MFCreateByteCacheFile(IUnknown *pReserved, IMFByteCacheFile **ppCacheFile)`:
//!   null `ppCacheFile` returns `E_POINTER` (`0x80004003`); zeros `*ppCacheFile`,
//!   constructs `NET::CByteCacheFile` (`0x5bb28`), retains optional `pReserved`.
//! - `NET::CByteCacheFile` implements `IUnknown` + `IMFByteCacheFile`
//!   (`IID {b32f3956-5504-48a2-80c9-e8373c2a1a11}`, `.rdata` `0xe7550`,
//!   10 COM slots at vtable `0xcc2f8`):
//!   `[0] QueryInterface`, `[1] AddRef`, `[2] Release`,
//!   `[3] CreateSegment(REFGUID, DWORD, DWORD, IMFByteCacheSegment**)`,
//!   `[4] RemoveSegment(REFGUID)`,
//!   `[5] BeginOpen(IMFBlockMap*, DWORD, IMFAsyncCallback*, IUnknown*)`,
//!   `[6] EndOpen(IMFAsyncResult*)`,
//!   `[7] BeginFlush(IMFAsyncCallback*, IUnknown*)`,
//!   `[8] EndFlush(IMFAsyncResult*)`,
//!   `[9] Close()`.
//! - `NET::CByteCacheSegment` implements `IUnknown` + `IMFByteCacheSegment`
//!   (`IID {c4a0381d-a1da-4e0f-a836-8f72d043e2d1}`, `.rdata` `0xe7540`,
//!   15 COM slots at vtable `0xcc350`):
//!   `[0] QueryInterface`, `[1] AddRef`, `[2] Release`,
//!   `[3] GetLimits(QWORD*, QWORD*)`,
//!   `[4] GetCurrentPosition(QWORD*)`,
//!   `[5] Seek(DWORD, LONGLONG, QWORD*)`,
//!   `[6] IsEndOfSegment(BOOL*)`,
//!   `[7] BeginWrite(const MF_BYTE_CACHE_WRITE_BUFFER*, DWORD, IMFAsyncCallback*, IUnknown*)`,
//!   `[8] EndWrite(IMFAsyncResult*)`,
//!   `[9] BeginRead(DWORD, IMFAsyncCallback*, IUnknown*)`,
//!   `[10] EndRead(IMFAsyncResult*, MF_BYTE_CACHE_READ_BUFFER**, DWORD*)`,
//!   `[11] BeginTrim(QWORD, DWORD, IMFAsyncCallback*, IUnknown*)`,
//!   `[12] EndTrim(IMFAsyncResult*)`,
//!   `[13] Close()`,
//!   `[14] Clone(DWORD, IMFByteCacheSegment**)`.
//! - Win64 descriptor layouts verified at `Node::BeginWrite` (`0xb0e8..0xb127`,
//!   `0x3959c`), `Node::EndWrite` (`0xae4e..0xae88`), `Node::EndRead`
//!   (`0xa7ec..0xa834`, `0x389ac`), and `ViewBlockElem` vtable `0xcceb0`:
//!   - `BeginWrite`: 16-byte descriptors (`{ pbData: *const u8, cbData: u32, _pad: u32 }`).
//!   - `EndRead`: 32-byte descriptors
//!     (`{ pbData: *mut u8, cbData: u32, _pad0: u32, pMediaBuffer: *mut c_void, cbOffset: u32 (0), _pad1: u32 }`),
//!     where `pMediaBuffer` implements `IMFMediaBuffer` (`vtable 0xcceb0`, 8 slots,
//!     `SetCurrentLength` returns `S_OK` iff equal to chunk length else `E_INVALIDARG`).
//! - On-disk `IMFBlockMap` serialization verified at `BeginOpen` (`0x7830`),
//!   `ContinueOpenFileHeader` (`0x63ac`), `ContinueOpenFreeBlocksTable` (`0x630c`),
//!   `ContinueOpenSegmentsTable` (`0x6248`), `ContinueOpenSegment` (`0x5fd4`),
//!   and `BeginFlush` (`0x7090`): Block 0 magic
//!   `{aa7a284b-421e-42a2-9f9b-16fb1621f1bb}`, dirty bit at `+0x10`,
//!   `FreeBlocksTable` at `+0x14`, `SegmentsTable` at `+0x11c`, 292-byte
//!   (`0x124`) `SegmentEntry` records starting at `+0x124`, minimum block size
//!   `0x248` (584 bytes).
//!
//! Only a live local `MFCreateFileBlockMap` can back a cache. Third-party
//! block maps could reenter the allocator while it is committing a page.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod storage;

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use super::cache_async::{dispatch_completion_callback, retain_targets, GuestComRef};
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::{MF_E_INVALIDINDEX, MF_E_INVALIDREQUEST};
use crate::misc::mfplat::async_work::{async_extension, is_live_native_result, pin_native_result};
use crate::misc::mfplat::{
    IID_IMFAsyncCallback, IID_IMFMediaBuffer, MFPutWorkItem, MFASYNC_CALLBACK_QUEUE_MULTITHREADED,
};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE, S_OK,
};

use storage::{
    alloc_zeroed_block, commit_tracked, init_new_persistent_header, load_existing_persistent,
    BlockMapClient, FlushSegmentSnapshot,
};

// ============================================================================
// Constants, IIDs & Bounded Resource Limits
// ============================================================================

/// `IID_IMFByteCacheFile` (`mfnetcore.dll` `.rdata` `0xe7550`).
const IID_IMF_BYTE_CACHE_FILE: Guid = guid("b32f3956-5504-48a2-80c9-e8373c2a1a11");

/// `IID_IMFByteCacheSegment` (`mfnetcore.dll` `.rdata` `0xe7540`).
const IID_IMF_BYTE_CACHE_SEGMENT: Guid = guid("c4a0381d-a1da-4e0f-a836-8f72d043e2d1");

const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;
const HRESULT_ERROR_ACCESS_DENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const HRESULT_ERROR_ALREADY_EXISTS: HRESULT = 0x8007_00B7u32 as HRESULT;
const HRESULT_ERROR_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as HRESULT;

const ACCESS_WRITE_BIT: u32 = 0x0000_0002;
const OPEN_FAIL_IF_EXIST_BIT: u32 = 0x0000_0010;
const OPEN_REPLACE_IF_EXIST_MASK: u32 = 0x0000_0120;
const OPEN_FAIL_IF_NOT_EXIST_BIT: u32 = 0x0000_0040;
const FILE_OPEN_PERSISTENT_BIT: u32 = 0x0000_0001;

const SEEK_ORIGIN_BEGIN: u32 = 0;
const SEEK_ORIGIN_CURRENT: u32 = 1;
const TRIM_ORIGIN_BEGIN: u32 = 0;
const TRIM_ORIGIN_END: u32 = 1;

const MIN_BLOCK_SIZE: u32 = 0x248;
const MAX_BLOCK_SIZE: u32 = 16 * 1024 * 1024;
const MAX_SEGMENTS: usize = 1024;
const MAX_PAGES_PER_SEGMENT: usize = 65_536;
const MAX_FREE_BLOCKS: usize = 65_536;
const MAX_TABLE_CHAIN_BLOCKS: usize = 1024;

const MAX_LIVE_FILES: usize = 256;
const MAX_LIVE_SEGMENTS: usize = 1024;
const MAX_LIVE_READ_BUFFERS: usize = 4096;
const MAX_LIVE_JOBS: usize = 512;
const MAX_PENDING_ASYNC_OPS: usize = 256;
const MAX_BUFFERS_PER_WRITE: u32 = 1024;
const MAX_IO_BYTES: usize = 16 * 1024 * 1024;
const MAX_PENDING_READS_PER_SEGMENT: usize = 64;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

// ============================================================================
// Wire-Format Win64 Descriptor Structs (Verified in mfnetcore.dll)
// ============================================================================

/// Win64 `BeginWrite` 16-byte buffer descriptor (`0xb0e8..0xb127`, `0xae4e..0xae88`).
#[repr(C)]
#[derive(Clone, Copy)]
struct WriteBufferDesc {
    pb_data: u64,
    cb_data: u32,
    _pad: u32,
}

const _: () = assert!(size_of::<WriteBufferDesc>() == 16);

/// Win64 `EndRead` 32-byte buffer descriptor (`0xa7ec..0xa834`, `0x389ac`).
#[repr(C)]
#[derive(Clone, Copy)]
struct ReadBufferDesc {
    pb_data: u64,
    cb_data: u32,
    _pad0: u32,
    p_media_buffer: u64,
    cb_offset: u32,
    _pad1: u32,
}

const _: () = assert!(size_of::<ReadBufferDesc>() == 32);

// ============================================================================
// Private COM Tables & Checked Guest Memory Helpers
// ============================================================================

static LIVE_CACHE_FILES: LazyLock<PrivateComTable<ByteCacheFileState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_FILES));
static LIVE_CACHE_SEGMENTS: LazyLock<PrivateComTable<ByteCacheSegmentState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_SEGMENTS));
static LIVE_READ_BUFFERS: LazyLock<PrivateComTable<ReadBufferData>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_READ_BUFFERS));
static LIVE_WORK_JOBS: LazyLock<PrivateComTable<CacheWorkJob>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_JOBS));

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_CACHE_FILES.overlaps_any(addr, len)
        || LIVE_CACHE_SEGMENTS.overlaps_any(addr, len)
        || LIVE_READ_BUFFERS.overlaps_any(addr, len)
        || LIVE_WORK_JOBS.overlaps_any(addr, len)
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
pub(super) fn writable_guest_span(addr: usize, len: usize) -> bool {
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
    if !readable_bytes(ptr.cast::<u8>(), size_of::<Guid>()) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

pub(super) unsafe fn is_own_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_CACHE_FILES.contains(addr)
        || LIVE_CACHE_SEGMENTS.contains(addr)
        || LIVE_READ_BUFFERS.contains(addr)
        || LIVE_WORK_JOBS.contains(addr)
        || is_live_native_result(obj)
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == cache_file_vtable()
            || vt == cache_segment_vtable()
            || vt == read_buffer_vtable()
            || vt == work_job_vtable()
        {
            return true;
        }
    }
    false
}

pub(super) unsafe fn validate_async_callback(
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
    if is_own_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(add_ref_fn)
}

unsafe fn validate_optional_unknown(obj: *mut c_void) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Ok(());
    }
    validated_com_method(obj, 1)?;
    validated_com_method(obj, 2)?;
    Ok(())
}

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
            .map(|_| Self)
            .map_err(|_| E_OUTOFMEMORY)
    }
}

impl Drop for PendingAsyncPermit {
    fn drop(&mut self) {
        PENDING_ASYNC_OPS.fetch_sub(1, Ordering::AcqRel);
    }
}

// ============================================================================
// Core State: ByteCacheFile, SegmentNode, ByteCacheSegment, ReadBuffer
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileLifecycle {
    Unopened,
    Opening,
    Open,
    Closed,
}

struct ByteCacheFileInner {
    lifecycle: FileLifecycle,
    block_map: Option<Arc<BlockMapClient>>,
    block_size: u32,
    persistent: bool,
    clean_header: bool,
    free_blocks: Vec<u32>,
    free_cont_blocks: Vec<u32>,
    seg_cont_blocks: Vec<u32>,
    segments: Vec<Arc<SegmentNode>>,
}

struct ByteCacheFileState {
    owner_id: u64,
    _reserved: Option<GuestComRef>,
    /// Serializes `IMFBlockMap` control-block mutations and flush writes.
    /// Never held across guest completion callbacks (`MFInvokeCallback`).
    io_lock: Mutex<()>,
    inner: Mutex<ByteCacheFileInner>,
}

impl ByteCacheFileState {
    /// Called with the file I/O lock held, before modifying a flushed image.
    /// Only the local map receives this I/O. No guest completion runs here.
    unsafe fn prepare_mutation(&self) -> Result<(), HRESULT> {
        let (map, size) = {
            let f = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if f.lifecycle != FileLifecycle::Open {
                return Err(MF_E_INVALIDREQUEST);
            }
            if !f.block_map.as_ref().is_some_and(|m| m.is_open()) {
                return Err(MF_E_INVALIDREQUEST);
            }
            if !f.clean_header {
                return Ok(());
            }
            (f.block_map.clone().ok_or(E_ABORT)?, f.block_size)
        };
        storage::mark_dirty(&map, size as usize)?;
        map.flush()?;
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clean_header = false;
        Ok(())
    }
}

struct PendingRead {
    start: u64,
    req_end: u64,
    revision: u64,
    seg: Weak<ByteCacheSegmentState>,
    callback: GuestComRef,
    state: Option<Arc<GuestComRef>>,
    permit: PendingAsyncPermit,
}

struct SegmentNodeInner {
    removed: bool,
    first_page_index: u32,
    first_page_offset: u32,
    last_page_valid_bytes: u32,
    pages: Vec<Option<u32>>,
    page_cont_blocks: Vec<u32>,
    active_writers: usize,
    pending_reads: Vec<PendingRead>,
}

impl SegmentNodeInner {
    #[inline]
    fn begin_pos(&self, block_size: u32) -> u64 {
        u64::from(self.first_page_index)
            .saturating_mul(u64::from(block_size))
            .saturating_add(u64::from(self.first_page_offset))
    }

    #[inline]
    fn end_pos(&self, block_size: u32) -> u64 {
        let bs = u64::from(block_size);
        let page_count = self.pages.len() as u64;
        if page_count == 0 {
            self.begin_pos(block_size)
        } else if self.last_page_valid_bytes == 0 {
            u64::from(self.first_page_index)
                .saturating_add(page_count)
                .saturating_mul(bs)
        } else {
            u64::from(self.first_page_index)
                .saturating_add(page_count - 1)
                .saturating_mul(bs)
                .saturating_add(u64::from(self.last_page_valid_bytes))
        }
    }

    #[inline]
    fn length(&self, block_size: u32) -> u64 {
        self.end_pos(block_size)
            .saturating_sub(self.begin_pos(block_size))
    }

    fn set_end_pos(&mut self, new_end: u64, block_size: u32) -> Result<(), HRESULT> {
        let bs = u64::from(block_size);
        let begin = self.begin_pos(block_size);
        if new_end <= begin {
            self.last_page_valid_bytes = 0;
            return Ok(());
        }
        let last_byte = new_end - 1;
        let last_page = last_byte / bs;
        let first_page = u64::from(self.first_page_index);
        if last_page < first_page {
            return Err(MF_E_INVALIDINDEX);
        }
        let needed_pages = (last_page - first_page + 1) as usize;
        if needed_pages > MAX_PAGES_PER_SEGMENT {
            return Err(E_OUTOFMEMORY);
        }
        if self.pages.len() < needed_pages {
            if self
                .pages
                .try_reserve(needed_pages - self.pages.len())
                .is_err()
            {
                return Err(E_OUTOFMEMORY);
            }
            self.pages.resize(needed_pages, None);
        }
        self.last_page_valid_bytes = ((new_end - 1) % bs + 1) as u32;
        Ok(())
    }

    /// Mirrors `NET::CByteCacheSegmentNode::_SetLimits` (`0xad5f8`), returning
    /// any freed allocated data block indices to recycle to `file.free_blocks`.
    fn apply_limits(
        &mut self,
        new_begin: u64,
        new_end: u64,
        block_size: u32,
    ) -> Result<Vec<u32>, HRESULT> {
        let bs = u64::from(block_size);
        let new_end = new_end.max(new_begin);
        let new_first_page_u64 = new_begin / bs;
        let new_first_page =
            u32::try_from(new_first_page_u64).map_err(|_| HRESULT_ERROR_ARITHMETIC_OVERFLOW)?;
        let new_first_off = (new_begin % bs) as u32;

        let mut freed = Vec::new();
        if new_end == new_begin {
            for blk in self.pages.drain(..).flatten() {
                freed.push(blk);
            }
            self.first_page_index = new_first_page;
            self.first_page_offset = new_first_off;
            self.last_page_valid_bytes = 0;
            return Ok(freed);
        }

        let new_last_page_u64 = (new_end - 1) / bs;
        let new_page_count = (new_last_page_u64 - new_first_page_u64 + 1) as usize;
        if new_page_count > MAX_PAGES_PER_SEGMENT {
            return Err(E_OUTOFMEMORY);
        }
        let old_first = u64::from(self.first_page_index);
        let mut next_pages = vec![None; new_page_count];
        for (old_rel, &opt_blk) in self.pages.iter().enumerate() {
            let Some(blk) = opt_blk else {
                continue;
            };
            let abs_page = old_first + old_rel as u64;
            if abs_page >= new_first_page_u64 && abs_page <= new_last_page_u64 {
                let new_rel = (abs_page - new_first_page_u64) as usize;
                next_pages[new_rel] = Some(blk);
            } else {
                freed.push(blk);
            }
        }
        self.first_page_index = new_first_page;
        self.first_page_offset = new_first_off;
        self.last_page_valid_bytes = ((new_end - 1) % bs + 1) as u32;
        self.pages = next_pages;
        Ok(freed)
    }
}

struct SegmentNode {
    owner_id: u64,
    id: Guid,
    block_size: u32,
    inner: Mutex<SegmentNodeInner>,
}

fn recycle_block(f: &mut ByteCacheFileInner, blk: u32) {
    if (!f.persistent || blk != 0) && f.free_blocks.len() < MAX_FREE_BLOCKS {
        f.free_blocks.push(blk);
    }
}

struct ByteCacheSegmentInner {
    position: u64,
    revision: u64,
    open: bool,
}

impl ByteCacheSegmentInner {
    fn set_position(&mut self, position: u64) -> u64 {
        self.position = position;
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }
}

struct ByteCacheSegmentState {
    file: Arc<ByteCacheFileState>,
    node: Arc<SegmentNode>,
    writable: bool,
    inner: Mutex<ByteCacheSegmentInner>,
}

impl ByteCacheSegmentState {
    fn enqueue(&self, job: CacheWorkJob, old_position: u64, revision: u64) -> HRESULT {
        let hr = enqueue_work_job(job);
        if hr < 0 {
            // Releasing the callback on rejection may have reentered Seek.
            let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if s.revision == revision {
                s.set_position(old_position);
            }
        }
        hr
    }

    fn close_internal(&self) {
        let (aborted, ready, end, removed) = {
            let mut n = self.node.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !s.open {
                return;
            }
            s.open = false;
            if self.writable {
                n.active_writers = n.active_writers.saturating_sub(1);
            }
            let (aborted, remaining) = std::mem::take(&mut n.pending_reads)
                .into_iter()
                .partition::<Vec<_>, _>(|pr| std::ptr::eq(pr.seg.as_ptr(), self));
            let ready = if n.active_writers == 0 {
                remaining
            } else {
                n.pending_reads = remaining;
                Vec::new()
            };
            (aborted, ready, n.end_pos(self.node.block_size), n.removed)
        };
        abort_pending_reads(self.node.owner_id, aborted);
        dispatch_clamped_pending_reads(&self.file, &self.node, ready, end, removed);
    }
}

impl Drop for ByteCacheSegmentState {
    fn drop(&mut self) {
        self.close_internal();
    }
}

struct ReadBufferData {
    view: ProcessView,
    len: u32,
}

/// Owned reference to one `LIVE_READ_BUFFERS` COM handle held by `ReadCompletion`.
struct OwnedReadBuffer(*mut c_void, Arc<ReadBufferData>);

unsafe impl Send for OwnedReadBuffer {}
unsafe impl Sync for OwnedReadBuffer {}

impl OwnedReadBuffer {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedReadBuffer {
    fn drop(&mut self) {
        unsafe {
            LIVE_READ_BUFFERS.release_pinned(self.0, &self.1);
        }
    }
}

struct MaterializedRead {
    _desc_view: ProcessView,
    _buffers: Vec<OwnedReadBuffer>,
}

// ============================================================================
// Async Completion Payloads & Worker Jobs
// ============================================================================

struct OpenCompletion {
    file: Weak<ByteCacheFileState>,
    map: Weak<BlockMapClient>,
    status: Mutex<Option<HRESULT>>,
}

impl Drop for OpenCompletion {
    fn drop(&mut self) {
        // Queue shutdown or an abandoned result must not wedge BeginOpen.
        if let (Some(file), Some(map)) = (self.file.upgrade(), self.map.upgrade()) {
            cancel_open(&file, &map);
        }
    }
}

struct FlushCompletion {
    file_owner_id: u64,
    status: Mutex<Option<HRESULT>>,
}

struct WriteCompletion {
    node_owner_id: u64,
    status: Mutex<Option<HRESULT>>,
}

struct ReadCompletion {
    node_owner_id: u64,
    status: Mutex<Option<Result<Vec<Arc<ReadBufferData>>, HRESULT>>>,
    materialized: Mutex<Option<MaterializedRead>>,
}

#[derive(Clone, Copy)]
enum TrimRange {
    Begin(u64),
    End(u64),
}

struct TrimCompletion {
    node_owner_id: u64,
    range: Mutex<Option<TrimRange>>,
}

enum CacheWorkJob {
    Flush {
        file: Arc<ByteCacheFileState>,
        callback: GuestComRef,
        state: Option<Arc<GuestComRef>>,
        _permit: PendingAsyncPermit,
    },
    Open {
        // Own cancellation from submission until the result takes over.
        // MF shutdown can discard a queued job without invoking it.
        // Keep `block_map` weak so a failing `EndOpen` releases the map claim
        // synchronously even while this job is still live on a worker thread.
        completion: Mutex<Option<OpenCompletion>>,
        file: Arc<ByteCacheFileState>,
        block_map: Weak<BlockMapClient>,
        block_size: u32,
        callback: GuestComRef,
        state: Option<Arc<GuestComRef>>,
        _permit: PendingAsyncPermit,
    },
    Write {
        file: Arc<ByteCacheFileState>,
        node: Arc<SegmentNode>,
        start: u64,
        payload: Vec<u8>,
        callback: GuestComRef,
        state: Option<Arc<GuestComRef>>,
        _permit: PendingAsyncPermit,
    },
    Read {
        file: Arc<ByteCacheFileState>,
        node: Arc<SegmentNode>,
        start: u64,
        end: u64,
        callback: GuestComRef,
        state: Option<Arc<GuestComRef>>,
        _permit: PendingAsyncPermit,
    },
    Trim {
        node_owner_id: u64,
        range: TrimRange,
        callback: GuestComRef,
        state: Option<Arc<GuestComRef>>,
        _permit: PendingAsyncPermit,
    },
}

fn enqueue_work_job(job: CacheWorkJob) -> HRESULT {
    submit_work_job(&Arc::new(job))
}

fn submit_work_job(job_arc: &Arc<CacheWorkJob>) -> HRESULT {
    let worker = match LIVE_WORK_JOBS.alloc(work_job_vtable(), Arc::clone(job_arc)) {
        Ok(w) => w,
        Err(hr) => return hr,
    };
    let hr = unsafe { MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_MULTITHREADED, worker, null_mut()) };
    unsafe {
        LIVE_WORK_JOBS.release_pinned(worker, job_arc);
    }
    hr
}

// BeginRead already succeeded. Deliver an asynchronous error even if no
// worker slot is available; MFInvokeCallback schedules the completion itself.
fn fail_read(
    node_owner_id: u64,
    callback: &GuestComRef,
    state: Option<&Arc<GuestComRef>>,
    hr: HRESULT,
) {
    let result = ReadCompletion {
        node_owner_id,
        status: Mutex::new(Some(Err(hr))),
        materialized: Mutex::new(None),
    };
    let dispatch = unsafe { dispatch_completion_callback(callback, state, hr, result) };
    if dispatch < 0 {
        log::warn!("byte cache: failed to deliver read error {hr:#x}: {dispatch:#x}");
    }
}

fn rollback_pending_read_cursor(pr: &PendingRead) {
    if let Some(seg) = pr.seg.upgrade() {
        let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        if s.revision == pr.revision {
            s.set_position(pr.start);
        }
    }
}

fn fail_pending_reads(node_owner_id: u64, pending: Vec<PendingRead>, hr: HRESULT) {
    for pr in &pending {
        rollback_pending_read_cursor(pr);
    }
    for pr in pending {
        fail_read(node_owner_id, &pr.callback, pr.state.as_ref(), hr);
    }
}

fn abort_pending_reads(node_owner_id: u64, pending: Vec<PendingRead>) {
    fail_pending_reads(node_owner_id, pending, E_ABORT);
}

fn dispatch_clamped_pending_reads(
    file: &Arc<ByteCacheFileState>,
    node: &Arc<SegmentNode>,
    pending: Vec<PendingRead>,
    end: u64,
    removed: bool,
) {
    for pr in pending {
        let seg = pr.seg.upgrade();
        let clamped_end = pr.req_end.min(end);
        let err = if removed || seg.is_none() {
            Some(E_ABORT)
        } else if pr.start > end {
            Some(MF_E_INVALIDINDEX)
        } else {
            None
        };
        let mut revision = pr.revision;
        let err = if let Some(seg) = &seg {
            let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
            let err = if !s.open { Some(E_ABORT) } else { err };
            if s.revision == revision {
                if err.is_some() {
                    s.set_position(pr.start);
                } else if clamped_end != pr.req_end {
                    revision = s.set_position(clamped_end);
                }
            }
            err
        } else {
            err
        };
        if let Some(hr) = err {
            fail_read(node.owner_id, &pr.callback, pr.state.as_ref(), hr);
            continue;
        }
        let job = Arc::new(CacheWorkJob::Read {
            file: Arc::clone(file),
            node: Arc::clone(node),
            start: pr.start,
            end: clamped_end,
            callback: pr.callback,
            state: pr.state,
            _permit: pr.permit,
        });
        let hr = submit_work_job(&job);
        if hr < 0 {
            if let Some(seg) = &seg {
                let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
                if s.revision == revision {
                    s.set_position(pr.start);
                }
            }
            if let CacheWorkJob::Read {
                callback, state, ..
            } = &*job
            {
                fail_read(node.owner_id, callback, state.as_ref(), hr);
            }
        }
    }
}

unsafe fn execute_open(
    file: &Arc<ByteCacheFileState>,
    block_map: &Arc<BlockMapClient>,
    block_size: u32,
) -> HRESULT {
    let _io_guard = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Opening
            || !f
                .block_map
                .as_ref()
                .is_some_and(|m| Arc::ptr_eq(m, block_map))
            || !block_map.is_open()
        {
            return E_ABORT;
        }
        if !f.persistent {
            return S_OK;
        }
    }
    match block_map.get_block_count() {
        Err(hr) => return hr,
        Ok(0) => return S_OK,
        Ok(_) => {}
    }
    // Abandoning the result must leave a previously clean cache reopenable.
    // Publish the dirty marker only when EndOpen accepts this map.
    let loaded = match load_existing_persistent(block_map, block_size as usize, false) {
        Ok(l) => l,
        Err(hr) => return hr,
    };
    let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
    if f.lifecycle != FileLifecycle::Opening {
        return E_ABORT;
    }
    f.clean_header = true;
    f.free_blocks = loaded.free_blocks;
    f.free_cont_blocks = loaded.free_cont_blocks;
    f.seg_cont_blocks = loaded.seg_cont_blocks;
    f.segments = loaded
        .segments
        .into_iter()
        .map(|ls| {
            Arc::new(SegmentNode {
                owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
                id: ls.id,
                block_size,
                inner: Mutex::new(SegmentNodeInner {
                    removed: false,
                    first_page_index: ls.first_page_index,
                    first_page_offset: ls.first_page_offset,
                    last_page_valid_bytes: ls.last_page_valid_bytes,
                    pages: ls
                        .pages
                        .into_iter()
                        .map(|b| if b == 0 { None } else { Some(b) })
                        .collect(),
                    page_cont_blocks: ls.page_cont_blocks,
                    active_writers: 0,
                    pending_reads: Vec::new(),
                }),
            })
        })
        .collect();
    S_OK
}

unsafe fn execute_write(
    file: &Arc<ByteCacheFileState>,
    node: &Arc<SegmentNode>,
    start: u64,
    payload: &[u8],
) -> HRESULT {
    let io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());

    let (block_map, block_size) = {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return E_ABORT;
        }
        let Some(ref bm) = f.block_map else {
            return E_ABORT;
        };
        (Arc::clone(bm), f.block_size)
    };

    let bs = u64::from(block_size);
    let bs_usize = block_size as usize;
    let total_len = payload.len() as u64;
    let Some(write_end) = start.checked_add(total_len) else {
        return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
    };

    // Stage replacements on fresh blocks. Failed multi-page writes must
    // leave both the visible data and the published length unchanged.
    let (first_page_index, old_end, old_pages) = {
        let n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return E_ABORT;
        }
        if start < n.begin_pos(block_size) {
            return MF_E_INVALIDINDEX;
        }
        (n.first_page_index, n.end_pos(block_size), n.pages.clone())
    };

    if total_len == 0 {
        return S_OK;
    }
    // A seek past a partial last page exposes its suffix. It can still
    // contain bytes discarded by EndTrim. Stage a zero-padded replacement
    // with the write, so a failed extension leaves the original page intact.
    let first_write = start / bs;
    let last_write = (write_end - 1) / bs;
    let prior_tail = (old_end % bs != 0
        && old_end / bs < first_write
        && old_pages.last().is_some_and(Option::is_some))
    .then_some(old_end / bs);
    let mut updates = Vec::new();
    let count = (last_write - first_write + 1) as usize + usize::from(prior_tail.is_some());
    if updates.try_reserve_exact(count).is_err() {
        return E_OUTOFMEMORY;
    }
    if let Err(hr) = file.prepare_mutation() {
        return hr;
    }
    let staged = (|| -> Result<(), HRESULT> {
        for abs_page in prior_tail.into_iter().chain(first_write..=last_write) {
            let page_start = abs_page * bs;
            let page_off = start.saturating_sub(page_start).min(bs) as usize;
            let src_off = page_start.saturating_sub(start) as usize;
            let chunk_len = (payload.len() - src_off).min(bs_usize - page_off);
            let rel_page = (abs_page - u64::from(first_page_index)) as usize;
            if rel_page >= MAX_PAGES_PER_SEGMENT {
                return Err(E_OUTOFMEMORY);
            }
            let reused = file
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .free_blocks
                .pop();
            let mut free: Vec<_> = reused.into_iter().collect();
            let (idx, buf) = match alloc_zeroed_block(&block_map, bs_usize, &mut free) {
                Ok(pair) => pair,
                Err(hr) => {
                    if let Some(blk) = reused {
                        recycle_block(
                            &mut file.inner.lock().unwrap_or_else(|e| e.into_inner()),
                            blk,
                        );
                    }
                    return Err(hr);
                }
            };
            updates.push((rel_page, idx));
            if chunk_len != bs_usize {
                if let Some(&Some(blk_idx)) = old_pages.get(rel_page) {
                    let bytes = block_map.load_block(blk_idx)?.read_all(bs_usize)?;
                    let valid = old_end.saturating_sub(page_start).min(bs) as usize;
                    buf.write_slice(bs_usize, 0, &bytes[..valid])?;
                }
            }
            if chunk_len != 0 {
                buf.write_slice(bs_usize, page_off, &payload[src_off..src_off + chunk_len])?;
            }
            block_map.commit_block(&buf)?;
        }
        Ok(())
    })();

    // Update segment end position and wake any pending reads now satisfied.
    let woken = {
        let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(hr) = staged.and_then(|_| n.set_end_pos(old_end.max(write_end), block_size)) {
            for (_, idx) in updates {
                recycle_block(&mut f, idx);
            }
            return hr;
        }
        for (rel, idx) in updates {
            if let Some(old) = n.pages[rel].replace(idx) {
                recycle_block(&mut f, old);
            }
        }
        let new_end = n.end_pos(block_size);
        let mut ready = Vec::new();
        let mut still_waiting = Vec::new();
        for pr in std::mem::take(&mut n.pending_reads) {
            if pr.req_end <= new_end {
                ready.push(pr);
            } else {
                still_waiting.push(pr);
            }
        }
        n.pending_reads = still_waiting;
        ready
    };

    drop(io);
    dispatch_clamped_pending_reads(file, node, woken, u64::MAX, false);
    S_OK
}

unsafe fn execute_read(
    file: &Arc<ByteCacheFileState>,
    node: &Arc<SegmentNode>,
    start: u64,
    end: u64,
) -> Result<Vec<Arc<ReadBufferData>>, HRESULT> {
    let _io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());

    let (block_map, block_size) = {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return Err(E_ABORT);
        }
        let Some(ref bm) = f.block_map else {
            return Err(E_ABORT);
        };
        (Arc::clone(bm), f.block_size)
    };

    let bs = u64::from(block_size);
    let bs_usize = block_size as usize;

    // Snapshot page indices covering [start, end) under node.inner.
    let slices: Vec<(Option<u32>, usize, usize)> = {
        let n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return Err(E_ABORT);
        }
        let seg_begin = n.begin_pos(block_size);
        let seg_end = n.end_pos(block_size);
        if start < seg_begin || start > seg_end {
            return Err(MF_E_INVALIDINDEX);
        }
        let clamped_end = end.min(seg_end);
        if start >= clamped_end {
            return Ok(Vec::new());
        }
        let first_u64 = u64::from(n.first_page_index);
        let mut out = Vec::new();
        let mut cur = start;
        while cur < clamped_end {
            let abs_page = cur / bs;
            let page_off = (cur % bs) as usize;
            let chunk_len = ((clamped_end - cur).min(bs - page_off as u64)) as usize;
            let blk_idx = if abs_page >= first_u64 {
                let rel = (abs_page - first_u64) as usize;
                n.pages.get(rel).copied().flatten()
            } else {
                None
            };
            out.push((blk_idx, page_off, chunk_len));
            cur += chunk_len as u64;
        }
        out
    };

    let mut chunks = Vec::with_capacity(slices.len());
    for (opt_blk_idx, page_off, chunk_len) in slices {
        let Some(view) = ProcessView::new(chunk_len) else {
            return Err(E_OUTOFMEMORY);
        };
        if let Some(blk_idx) = opt_blk_idx {
            let buf = block_map.load_block(blk_idx)?;
            let block_bytes = buf.read_all(bs_usize)?;
            std::ptr::copy_nonoverlapping(
                block_bytes.as_ptr().add(page_off),
                view.as_ptr().cast::<u8>(),
                chunk_len,
            );
        }
        chunks.push(Arc::new(ReadBufferData {
            view,
            len: chunk_len as u32,
        }));
    }
    Ok(chunks)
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

unsafe extern "win64" fn work_job_invoke(this: *mut c_void, _work_result: *mut c_void) -> HRESULT {
    let Some(job) = LIVE_WORK_JOBS.pin(this) else {
        return E_INVALIDARG;
    };
    let (callback, state) = match &*job {
        CacheWorkJob::Flush {
            callback, state, ..
        }
        | CacheWorkJob::Open {
            callback, state, ..
        }
        | CacheWorkJob::Write {
            callback, state, ..
        }
        | CacheWorkJob::Read {
            callback, state, ..
        }
        | CacheWorkJob::Trim {
            callback, state, ..
        } => (callback, state),
    };
    if callback.validate().is_err() || state.as_ref().is_some_and(|s| s.validate().is_err()) {
        if let CacheWorkJob::Open {
            file, block_map, ..
        } = &*job
        {
            if let Some(bm) = block_map.upgrade() {
                cancel_open(file, &bm);
            }
        }
        return E_POINTER;
    }
    match &*job {
        CacheWorkJob::Flush {
            file,
            callback,
            state,
            ..
        } => {
            let hr = execute_flush(file);
            let comp = FlushCompletion {
                file_owner_id: file.owner_id,
                status: Mutex::new(Some(hr)),
            };
            dispatch_completion_callback(callback, state.as_ref(), hr, comp)
        }
        CacheWorkJob::Open {
            file,
            block_map,
            block_size,
            completion,
            callback,
            state,
            ..
        } => {
            let Some(mut comp) = completion.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                return MF_E_INVALIDREQUEST;
            };
            // Drop the temporary strong BlockMapClient before delivering the
            // completion callback so a failing EndOpen releases the claim
            // synchronously before returning.
            let hr = match block_map.upgrade() {
                Some(bm) => execute_open(file, &bm, *block_size),
                None => E_ABORT,
            };
            comp.status = Mutex::new(Some(hr));
            dispatch_completion_callback(callback, state.as_ref(), hr, comp)
        }
        CacheWorkJob::Write {
            file,
            node,
            start,
            payload,
            callback,
            state,
            ..
        } => {
            let hr = execute_write(file, node, *start, payload);
            let comp = WriteCompletion {
                node_owner_id: node.owner_id,
                status: Mutex::new(Some(hr)),
            };
            dispatch_completion_callback(callback, state.as_ref(), hr, comp)
        }
        CacheWorkJob::Read {
            file,
            node,
            start,
            end,
            callback,
            state,
            ..
        } => {
            let res = execute_read(file, node, *start, *end);
            let hr = res.as_ref().err().copied().unwrap_or(S_OK);
            let comp = ReadCompletion {
                node_owner_id: node.owner_id,
                status: Mutex::new(Some(res)),
                materialized: Mutex::new(None),
            };
            dispatch_completion_callback(callback, state.as_ref(), hr, comp)
        }
        CacheWorkJob::Trim {
            node_owner_id,
            range,
            callback,
            state,
            ..
        } => {
            let comp = TrimCompletion {
                node_owner_id: *node_owner_id,
                range: Mutex::new(Some(*range)),
            };
            dispatch_completion_callback(callback, state.as_ref(), S_OK, comp)
        }
    }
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
// ReadView IMFMediaBuffer (vtable 0xcceb0, 8 COM slots)
// ============================================================================

unsafe extern "win64" fn read_buf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_READ_BUFFERS.query_interface(this, riid, ppv, &[IID_IMFMediaBuffer], writable_guest)
}

unsafe extern "win64" fn read_buf_add_ref(this: *mut c_void) -> u32 {
    LIVE_READ_BUFFERS.add_ref(this)
}

unsafe extern "win64" fn read_buf_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_READ_BUFFERS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn read_buf_lock(
    this: *mut c_void,
    ppb_buffer: *mut *mut u8,
    pcb_max_length: *mut u32,
    pcb_current_length: *mut u32,
) -> HRESULT {
    let Some(data) = LIVE_READ_BUFFERS.pin(this) else {
        return E_INVALIDARG;
    };
    if !ppb_buffer.is_null() && !writable_guest(ppb_buffer) {
        return E_POINTER;
    }
    if !pcb_max_length.is_null() && !writable_guest(pcb_max_length) {
        return E_POINTER;
    }
    if !pcb_current_length.is_null() && !writable_guest(pcb_current_length) {
        return E_POINTER;
    }
    if (!ppb_buffer.is_null()
        && !pcb_max_length.is_null()
        && spans_overlap(ppb_buffer as usize, 8, pcb_max_length as usize, 4))
        || (!ppb_buffer.is_null()
            && !pcb_current_length.is_null()
            && spans_overlap(ppb_buffer as usize, 8, pcb_current_length as usize, 4))
        || (!pcb_max_length.is_null()
            && !pcb_current_length.is_null()
            && spans_overlap(pcb_max_length as usize, 4, pcb_current_length as usize, 4))
    {
        return E_INVALIDARG;
    }
    if !ppb_buffer.is_null() {
        ppb_buffer.write_unaligned(data.view.as_ptr().cast::<u8>());
    }
    if !pcb_max_length.is_null() {
        pcb_max_length.write_unaligned(data.len);
    }
    if !pcb_current_length.is_null() {
        pcb_current_length.write_unaligned(data.len);
    }
    S_OK
}

unsafe extern "win64" fn read_buf_unlock(this: *mut c_void) -> HRESULT {
    if LIVE_READ_BUFFERS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn read_buf_get_length(this: *mut c_void, pcb_length: *mut u32) -> HRESULT {
    let Some(data) = LIVE_READ_BUFFERS.pin(this) else {
        return E_INVALIDARG;
    };
    if pcb_length.is_null() {
        return S_OK;
    }
    if !writable_guest(pcb_length) {
        return E_POINTER;
    }
    pcb_length.write_unaligned(data.len);
    S_OK
}

unsafe extern "win64" fn read_buf_set_current_length(
    this: *mut c_void,
    cb_current_length: u32,
) -> HRESULT {
    let Some(data) = LIVE_READ_BUFFERS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail mfnetcore.dll 0xad2e0: S_OK iff equal to fixed view chunk length, else E_INVALIDARG.
    if cb_current_length == data.len {
        S_OK
    } else {
        E_INVALIDARG
    }
}

fn read_buffer_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            read_buf_qi as *const () as usize,
            read_buf_add_ref as *const () as usize,
            read_buf_release as *const () as usize,
            read_buf_lock as *const () as usize,
            read_buf_unlock as *const () as usize,
            read_buf_get_length as *const () as usize,
            read_buf_set_current_length as *const () as usize,
            read_buf_get_length as *const () as usize,
        ]
    })
}

// ============================================================================
// CByteCacheFile (IMFByteCacheFile, vtable 0xcc2f8, 10 COM slots)
// ============================================================================

unsafe extern "win64" fn cache_file_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_CACHE_FILES.query_interface(this, riid, ppv, &[IID_IMF_BYTE_CACHE_FILE], writable_guest)
}

unsafe extern "win64" fn cache_file_add_ref(this: *mut c_void) -> u32 {
    LIVE_CACHE_FILES.add_ref(this)
}

unsafe extern "win64" fn cache_file_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_CACHE_FILES.release(this);
    drop(dropped);
    refs
}

impl Drop for ByteCacheFileState {
    fn drop(&mut self) {
        // Segments and queued operations can outlive the file interface.
        close_file_state(self);
    }
}

fn close_file_state(file: &ByteCacheFileState) {
    let (block_map, aborted) = {
        let _io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.lifecycle = FileLifecycle::Closed;
        let bm = f.block_map.take();
        let segs = std::mem::take(&mut f.segments);
        f.free_blocks.clear();
        f.free_cont_blocks.clear();
        f.seg_cont_blocks.clear();
        let mut pending = Vec::new();
        for node in segs {
            let mut n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
            n.removed = true;
            let drained = std::mem::take(&mut n.pending_reads);
            if !drained.is_empty() {
                pending.push((node.owner_id, drained));
            }
        }
        (bm, pending)
    };
    for (owner_id, reads) in aborted {
        abort_pending_reads(owner_id, reads);
    }
    if let Some(bm) = block_map {
        unsafe { bm.close() };
    }
}

unsafe extern "win64" fn cache_file_create_segment(
    this: *mut c_void,
    pguid_segment_id: *const Guid,
    dw_access_mode: u32,
    dw_open_mode: u32,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_span) = capture_out(pp_segment) else {
        return E_POINTER;
    };
    // Snapshot GUID before zeroing `*pp_segment` in case inputs alias.
    let seg_id = match read_guest_guid(pguid_segment_id) {
        Ok(g) => g,
        Err(hr) => {
            let _ = out_span.publish(None, || pp_segment.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_span.publish(None, || pp_segment.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let writable = (dw_access_mode & ACCESS_WRITE_BIT) != 0;
    let io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
    if f.lifecycle != FileLifecycle::Open || !f.block_map.as_ref().is_some_and(|m| m.is_open()) {
        return MF_E_INVALIDREQUEST;
    }
    let bs = f.block_size;
    let existing = f.segments.iter().position(|n| n.id == seg_id);
    match existing {
        Some(_) if dw_open_mode & OPEN_FAIL_IF_EXIST_BIT != 0 => {
            return HRESULT_ERROR_ALREADY_EXISTS
        }
        None if dw_open_mode & OPEN_FAIL_IF_NOT_EXIST_BIT != 0 => {
            return HRESULT_ERROR_FILE_NOT_FOUND
        }
        None if f.segments.len() >= MAX_SEGMENTS || f.segments.try_reserve(1).is_err() => {
            return E_OUTOFMEMORY
        }
        _ => {}
    }
    let fresh = existing.is_none() || dw_open_mode & OPEN_REPLACE_IF_EXIST_MASK != 0;
    let node = match existing {
        Some(idx) if !fresh => Arc::clone(&f.segments[idx]),
        _ => Arc::new(SegmentNode {
            owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
            id: seg_id,
            block_size: bs,
            inner: Mutex::new(SegmentNodeInner {
                removed: false,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: 0,
                pages: Vec::new(),
                page_cont_blocks: Vec::new(),
                active_writers: 0,
                pending_reads: Vec::new(),
            }),
        }),
    };
    // A staged handle has no writer count and cannot drain existing readers.
    let state = Arc::new(ByteCacheSegmentState {
        file: Arc::clone(&file),
        node: Arc::clone(&node),
        writable,
        inner: Mutex::new(ByteCacheSegmentInner {
            position: 0,
            revision: 0,
            open: false,
        }),
    });
    let raw = match LIVE_CACHE_SEGMENTS.alloc(cache_segment_vtable(), Arc::clone(&state)) {
        Ok(raw) => raw,
        Err(hr) => return hr,
    };
    if fresh {
        drop(f);
        if let Err(hr) = file.prepare_mutation() {
            LIVE_CACHE_SEGMENTS.release_pinned(raw, &state);
            return hr;
        }
        f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
    }
    let mut n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
    let mut cursor = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !out_span.publish(None, || pp_segment.write_unaligned(raw)) {
        drop(cursor);
        drop(n);
        LIVE_CACHE_SEGMENTS.release_pinned(raw, &state);
        return E_POINTER;
    }
    cursor.position = n.begin_pos(bs);
    cursor.open = true;
    if writable {
        n.active_writers += 1;
    }
    drop(cursor);
    drop(n);
    let mut pending = None;
    if fresh {
        if let Some(idx) = existing {
            let old = f.segments.remove(idx);
            let mut n = old.inner.lock().unwrap_or_else(|e| e.into_inner());
            n.removed = true;
            for blk in n.pages.drain(..).flatten() {
                recycle_block(&mut f, blk);
            }
            for blk in n.page_cont_blocks.drain(..) {
                recycle_block(&mut f, blk);
            }
            pending = Some((old.owner_id, std::mem::take(&mut n.pending_reads)));
        }
        f.segments.push(node);
    }
    drop(f);
    drop(io);
    if let Some((id, reads)) = pending {
        abort_pending_reads(id, reads);
    }
    S_OK
}

unsafe extern "win64" fn cache_file_remove_segment(
    this: *mut c_void,
    pguid_segment_id: *const Guid,
) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let seg_id = match read_guest_guid(pguid_segment_id) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let removed_pending = {
        let _io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        let Some(idx) = f.segments.iter().position(|n| n.id == seg_id) else {
            // Retail RemoveSegment (0x3553e): S_FALSE when segment is absent.
            return S_FALSE;
        };
        drop(f);
        if let Err(hr) = file.prepare_mutation() {
            return hr;
        }
        f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        let node = f.segments.remove(idx);
        let mut n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
        n.removed = true;
        for blk in n.pages.drain(..).flatten() {
            recycle_block(&mut f, blk);
        }
        for blk in n.page_cont_blocks.drain(..) {
            recycle_block(&mut f, blk);
        }
        let drained = std::mem::take(&mut n.pending_reads);
        (node.owner_id, drained)
    };

    if !removed_pending.1.is_empty() {
        abort_pending_reads(removed_pending.0, removed_pending.1);
    }
    S_OK
}

unsafe extern "win64" fn cache_file_begin_open(
    this: *mut c_void,
    p_block_map: *mut c_void,
    dw_flags: u32,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    if p_block_map.is_null() {
        return E_INVALIDARG;
    }
    let Some(map_id) = super::plugin124::local_block_map_id(p_block_map) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Unopened {
            return MF_E_INVALIDREQUEST;
        }
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let block_map = match BlockMapClient::retain(p_block_map) {
        Ok(bm) => Arc::new(bm),
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };

    // Query block map geometry outside file locks.
    if super::plugin124::local_block_map_id(p_block_map) != Some(map_id)
        || callback.validate().is_err()
        || !LIVE_CACHE_FILES
            .pin(this)
            .is_some_and(|current| Arc::ptr_eq(&current, &file))
    {
        return E_POINTER;
    }
    let block_size = match block_map.get_block_size() {
        Ok(sz) => sz,
        Err(hr) => return hr,
    };
    if !block_map.is_open() {
        return MF_E_INVALIDREQUEST;
    }
    let persistent = (dw_flags & FILE_OPEN_PERSISTENT_BIT) != 0;

    let weak_map = Arc::downgrade(&block_map);
    // Claim Opening state after COM reentry.
    {
        let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Unopened {
            return MF_E_INVALIDREQUEST;
        }
        f.lifecycle = FileLifecycle::Opening;
        f.block_map = Some(block_map);
        f.block_size = block_size;
        f.persistent = persistent;
    }

    enqueue_work_job(CacheWorkJob::Open {
        completion: Mutex::new(Some(OpenCompletion {
            file: Arc::downgrade(&file),
            map: weak_map.clone(),
            status: Mutex::new(None),
        })),
        file,
        block_map: weak_map,
        block_size,
        callback,
        state: state_ref,
        _permit: permit,
    })
}

fn cancel_open(file: &ByteCacheFileState, map: &Arc<BlockMapClient>) {
    let _io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
    if f.lifecycle == FileLifecycle::Opening
        && f.block_map.as_ref().is_some_and(|m| Arc::ptr_eq(m, map))
    {
        f.lifecycle = FileLifecycle::Unopened;
        f.block_map = None;
        f.segments.clear();
        f.free_blocks.clear();
        f.free_cont_blocks.clear();
        f.seg_cont_blocks.clear();
        f.clean_header = false;
    }
}

unsafe extern "win64" fn cache_file_end_open(this: *mut c_void, p_result: *mut c_void) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|v| v.downcast_ref::<OpenCompletion>())
    else {
        return E_INVALIDARG;
    };
    if !done.file.ptr_eq(&Arc::downgrade(&file)) {
        return E_INVALIDARG;
    }
    let Some(hr) = done.status.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return E_INVALIDARG;
    };
    let Some(map) = done.map.upgrade() else {
        return E_ABORT;
    };
    if hr < 0 || !map.is_open() {
        cancel_open(&file, &map);
        return if hr < 0 { hr } else { E_ABORT };
    }
    let io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let (persistent, existing, size) = {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Opening
            || !f.block_map.as_ref().is_some_and(|m| Arc::ptr_eq(m, &map))
        {
            return E_ABORT;
        }
        (f.persistent, f.clean_header, f.block_size as usize)
    };
    if persistent {
        let dirty = if existing {
            storage::mark_dirty(&map, size)
        } else {
            init_new_persistent_header(&map, size)
        };
        if let Err(error) = dirty.and_then(|()| map.flush()) {
            drop(io);
            cancel_open(&file, &map);
            return error;
        }
    }
    let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
    f.clean_header = false;
    f.lifecycle = FileLifecycle::Open;
    hr
}

unsafe extern "win64" fn cache_file_begin_flush(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };

    if callback.validate().is_err()
        || !LIVE_CACHE_FILES
            .pin(this)
            .is_some_and(|p| Arc::ptr_eq(&file, &p))
    {
        return E_POINTER;
    }
    if file
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lifecycle
        != FileLifecycle::Open
    {
        return MF_E_INVALIDREQUEST;
    }
    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    enqueue_work_job(CacheWorkJob::Flush {
        file,
        callback,
        state: state_ref,
        _permit: permit,
    })
}

unsafe fn execute_flush(file: &ByteCacheFileState) -> HRESULT {
    let _io = file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let (block_map, block_size, persistent) = {
        let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        let Some(ref bm) = f.block_map else {
            return MF_E_INVALIDREQUEST;
        };
        (Arc::clone(bm), f.block_size, f.persistent)
    };

    if persistent {
        // Do not overwrite continuation blocks while a previously clean
        // header still references them. Publish block zero last.
        if let Err(hr) = file.prepare_mutation() {
            return hr;
        }
        let (mut free_blocks, mut free_cont, mut seg_cont, mut seg_snaps, seg_ids) = {
            let f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
            if f.lifecycle != FileLifecycle::Open {
                return MF_E_INVALIDREQUEST;
            }
            let mut snaps = Vec::with_capacity(f.segments.len());
            let mut ids = Vec::with_capacity(f.segments.len());
            for node in &f.segments {
                let n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
                if n.removed {
                    continue;
                }
                snaps.push(FlushSegmentSnapshot {
                    id: node.id,
                    first_page_index: n.first_page_index,
                    first_page_offset: n.first_page_offset,
                    last_page_valid_bytes: n.last_page_valid_bytes,
                    pages: n.pages.iter().map(|b| b.unwrap_or(0)).collect(),
                    page_cont_blocks: n.page_cont_blocks.clone(),
                });
                ids.push(node.owner_id);
            }
            (
                f.free_blocks.clone(),
                f.free_cont_blocks.clone(),
                f.seg_cont_blocks.clone(),
                snaps,
                ids,
            )
        };

        let mut fresh = Vec::new();
        if let Err(hr) = commit_tracked(
            &block_map,
            block_size as usize,
            &mut free_blocks,
            &mut free_cont,
            &mut seg_cont,
            &mut seg_snaps,
            &mut fresh,
        ) {
            // Reused indices still belong to the original allocator snapshot.
            let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
            for idx in fresh {
                recycle_block(&mut f, idx);
            }
            return hr;
        }

        let mut f = file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        f.clean_header = true;
        f.free_blocks = free_blocks;
        f.free_cont_blocks = free_cont;
        f.seg_cont_blocks = seg_cont;
        for (owner_id, snap) in seg_ids.into_iter().zip(seg_snaps.into_iter()) {
            if let Some(node) = f.segments.iter().find(|n| n.owner_id == owner_id) {
                let mut n = node.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !n.removed {
                    n.page_cont_blocks = snap.page_cont_blocks;
                }
            }
        }
    }

    if let Err(hr) = block_map.flush() {
        if persistent {
            // Preserve the original I/O failure even if marking dirty fails.
            let _ = file.prepare_mutation();
        }
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn cache_file_end_flush(this: *mut c_void, p_result: *mut c_void) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|v| v.downcast_ref::<FlushCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.file_owner_id != file.owner_id {
        return E_INVALIDARG;
    }
    done.status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn cache_file_close(this: *mut c_void) -> HRESULT {
    let Some(file) = LIVE_CACHE_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    close_file_state(&file);
    S_OK
}

fn cache_file_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cache_file_qi as *const () as usize,
            cache_file_add_ref as *const () as usize,
            cache_file_release as *const () as usize,
            cache_file_create_segment as *const () as usize,
            cache_file_remove_segment as *const () as usize,
            cache_file_begin_open as *const () as usize,
            cache_file_end_open as *const () as usize,
            cache_file_begin_flush as *const () as usize,
            cache_file_end_flush as *const () as usize,
            cache_file_close as *const () as usize,
        ]
    })
}

// ============================================================================
// CByteCacheSegment (IMFByteCacheSegment, vtable 0xcc350, 15 COM slots)
// ============================================================================

unsafe extern "win64" fn cache_seg_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_CACHE_SEGMENTS.query_interface(
        this,
        riid,
        ppv,
        &[IID_IMF_BYTE_CACHE_SEGMENT],
        writable_guest,
    )
}

unsafe extern "win64" fn cache_seg_add_ref(this: *mut c_void) -> u32 {
    LIVE_CACHE_SEGMENTS.add_ref(this)
}

unsafe extern "win64" fn cache_seg_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_CACHE_SEGMENTS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn cache_seg_get_limits(
    this: *mut c_void,
    pqw_start: *mut u64,
    pqw_length: *mut u64,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let out_start = if pqw_start.is_null() {
        None
    } else {
        match capture_out(pqw_start) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let out_len = if pqw_length.is_null() {
        None
    } else {
        match capture_out(pqw_length) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    if !pqw_start.is_null()
        && !pqw_length.is_null()
        && spans_overlap(pqw_start as usize, 8, pqw_length as usize, 8)
    {
        return E_INVALIDARG;
    }

    let bs = seg.node.block_size;
    let (start, length) = {
        let n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        (n.begin_pos(bs), n.length(bs))
    };

    match (out_start.as_ref(), out_len.as_ref()) {
        (Some(s), Some(l)) => {
            if !s.publish(Some(l), || {
                pqw_start.write_unaligned(start);
                pqw_length.write_unaligned(length);
            }) {
                return E_POINTER;
            }
        }
        (Some(s), None) => {
            if !s.publish(None, || pqw_start.write_unaligned(start)) {
                return E_POINTER;
            }
        }
        (None, Some(l)) => {
            if !l.publish(None, || pqw_length.write_unaligned(length)) {
                return E_POINTER;
            }
        }
        (None, None) => {}
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_get_current_position(
    this: *mut c_void,
    pqw_position: *mut u64,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_pos) = capture_out(pqw_position) else {
        return E_POINTER;
    };
    let pos = seg.inner.lock().unwrap_or_else(|e| e.into_inner()).position;
    if !out_pos.publish(None, || pqw_position.write_unaligned(pos)) {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_seek(
    this: *mut c_void,
    dw_origin: u32,
    ll_offset: i64,
    pqw_new_position: *mut u64,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let out_pos = if pqw_new_position.is_null() {
        None
    } else {
        match capture_out(pqw_new_position) {
            Ok(s) => {
                if !s.publish(None, || pqw_new_position.write_unaligned(0)) {
                    return E_POINTER;
                }
                Some(s)
            }
            Err(hr) => return hr,
        }
    };

    let new_pos = {
        let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        let position = match dw_origin {
            SEEK_ORIGIN_BEGIN => ll_offset as u64,
            SEEK_ORIGIN_CURRENT => s.position.wrapping_add(ll_offset as u64),
            _ => return E_INVALIDARG,
        };
        s.set_position(position);
        position
    };

    if let Some(out) = out_pos {
        if !out.publish(None, || pqw_new_position.write_unaligned(new_pos)) {
            return E_POINTER;
        }
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_is_end_of_segment(
    this: *mut c_void,
    pf_end: *mut BOOL,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_end) = capture_out(pf_end) else {
        return E_POINTER;
    };
    let bs = seg.node.block_size;
    let is_end = {
        let n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        let s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        n.end_pos(bs) <= s.position
    };
    let val: BOOL = if is_end { 1 } else { 0 };
    if !out_end.publish(None, || pf_end.write_unaligned(val)) {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_begin_write(
    this: *mut c_void,
    p_buffers: *const WriteBufferDesc,
    c_buffers: u32,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    if c_buffers > MAX_BUFFERS_PER_WRITE {
        return E_INVALIDARG;
    }
    if c_buffers > 0 {
        let Some(desc_bytes) = (c_buffers as usize).checked_mul(size_of::<WriteBufferDesc>())
        else {
            return E_INVALIDARG;
        };
        if !readable_bytes(p_buffers.cast::<u8>(), desc_bytes) {
            return E_POINTER;
        }
    }

    // Validate descriptors and stage input bytes synchronously while caller memory is live.
    let mut total_bytes: u32 = 0;
    let mut descriptors = Vec::with_capacity(c_buffers as usize);
    for i in 0..(c_buffers as usize) {
        let desc = p_buffers.add(i).read_unaligned();
        if desc.cb_data != 0 {
            if desc.pb_data == 0 {
                return E_INVALIDARG;
            }
            let Some(next_total) = total_bytes.checked_add(desc.cb_data) else {
                return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
            };
            if (next_total as usize) > MAX_IO_BYTES {
                return E_OUTOFMEMORY;
            }
            if !readable_bytes(desc.pb_data as *const u8, desc.cb_data as usize) {
                return E_POINTER;
            }
            total_bytes = next_total;
            descriptors.push((desc.pb_data as *const u8, desc.cb_data as usize));
        }
    }

    let mut payload = Vec::new();
    if payload.try_reserve_exact(total_bytes as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for (ptr, len) in descriptors {
        if !readable_bytes(ptr, len) {
            return E_POINTER;
        }
        let start_len = payload.len();
        payload.resize(start_len + len, 0);
        std::ptr::copy_nonoverlapping(ptr, payload.as_mut_ptr().add(start_len), len);
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !LIVE_CACHE_SEGMENTS
        .pin(this)
        .is_some_and(|current| Arc::ptr_eq(&seg, &current))
    {
        return E_POINTER;
    }

    // Revalidate file, node, and iterator state after guest AddRef callbacks.
    let (start_pos, revision) = {
        let f = seg.file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        let bs = f.block_size;
        let n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return HRESULT_ERROR_FILE_NOT_FOUND;
        }
        if !seg.writable {
            return HRESULT_ERROR_ACCESS_DENIED;
        }
        let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !s.open {
            return MF_E_INVALIDREQUEST;
        }
        let pos = s.position;
        let Some(write_end) = pos.checked_add(u64::from(total_bytes)) else {
            return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
        };
        if pos < n.begin_pos(bs) {
            return MF_E_INVALIDINDEX;
        }
        if total_bytes > 0 {
            let bs_u64 = u64::from(bs);
            let last_page = (write_end - 1) / bs_u64;
            let first_u64 = u64::from(n.first_page_index);
            if last_page < first_u64 || (last_page - first_u64 + 1) as usize > MAX_PAGES_PER_SEGMENT
            {
                return E_OUTOFMEMORY;
            }
        }
        (pos, s.set_position(write_end))
    };

    seg.enqueue(
        CacheWorkJob::Write {
            file: Arc::clone(&seg.file),
            node: Arc::clone(&seg.node),
            start: start_pos,
            payload,
            callback,
            state: state_ref,
            _permit: permit,
        },
        start_pos,
        revision,
    )
}

unsafe extern "win64" fn cache_seg_end_write(this: *mut c_void, p_result: *mut c_void) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|v| v.downcast_ref::<WriteCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.node_owner_id != seg.node.owner_id {
        return E_INVALIDARG;
    }
    let Some(hr) = done.status.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return E_INVALIDARG;
    };
    if hr < 0 {
        return hr;
    }
    let removed = seg
        .node
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .removed;
    if removed {
        return E_ABORT;
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_begin_read(
    this: *mut c_void,
    cb_read: u32,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    if (cb_read as usize) > MAX_IO_BYTES {
        return E_OUTOFMEMORY;
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !LIVE_CACHE_SEGMENTS
        .pin(this)
        .is_some_and(|current| Arc::ptr_eq(&seg, &current))
    {
        return E_POINTER;
    }

    let (start, end, revision) = {
        let f = seg.file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        let bs = f.block_size;
        let mut n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return HRESULT_ERROR_FILE_NOT_FOUND;
        }
        let mut s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !s.open {
            return MF_E_INVALIDREQUEST;
        }
        let pos = s.position;
        let Some(req_end) = pos.checked_add(u64::from(cb_read)) else {
            return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
        };
        let seg_begin = n.begin_pos(bs);
        let seg_end = n.end_pos(bs);
        if pos < seg_begin {
            return MF_E_INVALIDINDEX;
        }
        if req_end <= seg_end {
            (pos, req_end, s.set_position(req_end))
        } else if n.active_writers == 0 {
            if pos > seg_end {
                return MF_E_INVALIDINDEX;
            }
            (pos, seg_end, s.set_position(seg_end))
        } else {
            if n.pending_reads.len() >= MAX_PENDING_READS_PER_SEGMENT {
                return E_OUTOFMEMORY;
            }
            let revision = s.set_position(req_end);
            n.pending_reads.push(PendingRead {
                start: pos,
                req_end,
                revision,
                seg: Arc::downgrade(&seg),
                callback,
                state: state_ref,
                permit,
            });
            return S_OK;
        }
    };

    seg.enqueue(
        CacheWorkJob::Read {
            file: Arc::clone(&seg.file),
            node: Arc::clone(&seg.node),
            start,
            end,
            callback,
            state: state_ref,
            _permit: permit,
        },
        start,
        revision,
    )
}

unsafe extern "win64" fn cache_seg_end_read(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_buffers: *mut *mut ReadBufferDesc,
    pc_buffers: *mut u32,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_bufs) = capture_out(pp_buffers) else {
        return E_POINTER;
    };
    let Ok(out_count) = capture_out(pc_buffers) else {
        let _ = out_bufs.publish(None, || pp_buffers.write_unaligned(null_mut()));
        return E_POINTER;
    };
    if spans_overlap(pp_buffers as usize, 8, pc_buffers as usize, 4) {
        return E_INVALIDARG;
    }
    if !out_bufs.publish(Some(&out_count), || {
        pp_buffers.write_unaligned(null_mut());
        pc_buffers.write_unaligned(0);
    }) {
        return E_POINTER;
    }

    let Some(pinned) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|v| v.downcast_ref::<ReadCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.node_owner_id != seg.node.owner_id {
        return E_INVALIDARG;
    }
    let Some(result_chunks) = done.status.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return E_INVALIDARG;
    };
    let chunks = match result_chunks {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    if seg
        .node
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .removed
    {
        return E_ABORT;
    }
    if chunks.is_empty() {
        // Retail Node::EndRead (0x38949 / 0x38954): S_FALSE at EOF with 0 buffers.
        return S_FALSE;
    }

    let Some(desc_bytes) = chunks.len().checked_mul(size_of::<ReadBufferDesc>()) else {
        return E_OUTOFMEMORY;
    };
    let Some(desc_view) = ProcessView::new(desc_bytes) else {
        return E_OUTOFMEMORY;
    };
    let mut owned_bufs = Vec::with_capacity(chunks.len());
    let desc_base = desc_view.as_ptr().cast::<ReadBufferDesc>();
    for (i, chunk) in chunks.into_iter().enumerate() {
        let pb_data = chunk.view.as_ptr() as u64;
        let cb_data = chunk.len;
        let raw_buf = match LIVE_READ_BUFFERS.alloc(read_buffer_vtable(), Arc::clone(&chunk)) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let owned = OwnedReadBuffer(raw_buf, chunk);
        desc_base.add(i).write_unaligned(ReadBufferDesc {
            pb_data,
            cb_data,
            _pad0: 0,
            p_media_buffer: owned.as_ptr() as u64,
            cb_offset: 0,
            _pad1: 0,
        });
        owned_bufs.push(owned);
    }

    let count = owned_bufs.len() as u32;
    let desc_ptr = desc_view.as_ptr().cast::<ReadBufferDesc>();
    {
        let mut mat = done.materialized.lock().unwrap_or_else(|e| e.into_inner());
        *mat = Some(MaterializedRead {
            _desc_view: desc_view,
            _buffers: owned_bufs,
        });
    }

    if !out_bufs.publish(Some(&out_count), || {
        pp_buffers.write_unaligned(desc_ptr);
        pc_buffers.write_unaligned(count);
    }) {
        *done.materialized.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn cache_seg_begin_trim(
    this: *mut c_void,
    qw_length_to_trim: u64,
    dw_trim_origin: u32,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_async_callback(p_callback, E_INVALIDARG) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (callback, state_ref) = match retain_targets(p_callback, punk_state) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    if !LIVE_CACHE_SEGMENTS
        .pin(this)
        .is_some_and(|current| Arc::ptr_eq(&seg, &current))
    {
        return E_POINTER;
    }

    let range = {
        let f = seg.file.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.lifecycle != FileLifecycle::Open {
            return MF_E_INVALIDREQUEST;
        }
        let bs = f.block_size;
        let n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return HRESULT_ERROR_FILE_NOT_FOUND;
        }
        if !seg.writable {
            return HRESULT_ERROR_ACCESS_DENIED;
        }
        if !seg.inner.lock().unwrap_or_else(|e| e.into_inner()).open {
            return MF_E_INVALIDREQUEST;
        }
        match dw_trim_origin {
            TRIM_ORIGIN_BEGIN => {
                let Some(end_trim) = n.begin_pos(bs).checked_add(qw_length_to_trim) else {
                    return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
                };
                TrimRange::Begin(end_trim)
            }
            TRIM_ORIGIN_END => {
                let Some(start_trim) = n.end_pos(bs).checked_sub(qw_length_to_trim) else {
                    return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
                };
                TrimRange::End(start_trim)
            }
            _ => return E_INVALIDARG,
        }
    };

    enqueue_work_job(CacheWorkJob::Trim {
        node_owner_id: seg.node.owner_id,
        range,
        callback,
        state: state_ref,
        _permit: permit,
    })
}

unsafe extern "win64" fn cache_seg_end_trim(this: *mut c_void, p_result: *mut c_void) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned) = pin_native_result(p_result) else {
        return E_INVALIDARG;
    };
    let Some(done) = async_extension(pinned.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|v| v.downcast_ref::<TrimCompletion>())
    else {
        return E_INVALIDARG;
    };
    if done.node_owner_id != seg.node.owner_id {
        return E_INVALIDARG;
    }
    let Some(range_res) = done.range.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return E_INVALIDARG;
    };
    let io = seg.file.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let bs = seg.node.block_size;
    let (target_begin, target_end) = {
        let n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed || !seg.inner.lock().unwrap_or_else(|e| e.into_inner()).open {
            return E_ABORT;
        }
        if !seg.writable {
            return HRESULT_ERROR_ACCESS_DENIED;
        }
        let begin = n.begin_pos(bs);
        let end = n.end_pos(bs);
        match range_res {
            TrimRange::Begin(pos) if pos > begin && begin < end => {
                if pos / u64::from(bs) > u64::from(u32::MAX) {
                    return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
                }
                (pos, end.max(pos))
            }
            TrimRange::End(pos) if pos < end => (begin, pos.max(begin)),
            _ => return S_OK,
        }
    };
    if let Err(hr) = seg.file.prepare_mutation() {
        return hr;
    }
    let mut f = seg.file.inner.lock().unwrap_or_else(|e| e.into_inner());
    let mut n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !seg.inner.lock().unwrap_or_else(|e| e.into_inner()).open {
        return E_ABORT;
    }
    let freed = match n.apply_limits(target_begin, target_end, bs) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    for blk in freed {
        recycle_block(&mut f, blk);
    }
    let (invalid, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut n.pending_reads)
        .into_iter()
        .partition(|pr| pr.start < target_begin);
    n.pending_reads = waiting;
    drop(n);
    drop(f);
    drop(io);
    fail_pending_reads(seg.node.owner_id, invalid, MF_E_INVALIDINDEX);
    S_OK
}

unsafe extern "win64" fn cache_seg_close(this: *mut c_void) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    seg.close_internal();
    S_OK
}

unsafe extern "win64" fn cache_seg_clone(
    this: *mut c_void,
    dw_access_mode: u32,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    let Some(seg) = LIVE_CACHE_SEGMENTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Ok(out_span) = capture_out(pp_segment) else {
        return E_POINTER;
    };
    if !out_span.publish(None, || pp_segment.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let writable = (dw_access_mode & ACCESS_WRITE_BIT) != 0;
    let pos = {
        let mut n = seg.node.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.removed {
            return MF_E_INVALIDREQUEST;
        }
        let s = seg.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !s.open {
            return MF_E_INVALIDREQUEST;
        }
        if writable {
            n.active_writers += 1;
        }
        s.position
    };

    let cloned_state = Arc::new(ByteCacheSegmentState {
        file: Arc::clone(&seg.file),
        node: Arc::clone(&seg.node),
        writable,
        inner: Mutex::new(ByteCacheSegmentInner {
            position: pos,
            revision: 0,
            open: true,
        }),
    });
    let raw_seg = match LIVE_CACHE_SEGMENTS.alloc(cache_segment_vtable(), cloned_state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    if !out_span.publish(None, || pp_segment.write_unaligned(raw_seg)) {
        if let Some(revoked) = LIVE_CACHE_SEGMENTS.revoke(raw_seg) {
            drop(revoked);
        }
        return E_POINTER;
    }
    S_OK
}

fn cache_segment_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cache_seg_qi as *const () as usize,
            cache_seg_add_ref as *const () as usize,
            cache_seg_release as *const () as usize,
            cache_seg_get_limits as *const () as usize,
            cache_seg_get_current_position as *const () as usize,
            cache_seg_seek as *const () as usize,
            cache_seg_is_end_of_segment as *const () as usize,
            cache_seg_begin_write as *const () as usize,
            cache_seg_end_write as *const () as usize,
            cache_seg_begin_read as *const () as usize,
            cache_seg_end_read as *const () as usize,
            cache_seg_begin_trim as *const () as usize,
            cache_seg_end_trim as *const () as usize,
            cache_seg_close as *const () as usize,
            cache_seg_clone as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Export: mf.dll!MFCreateByteCacheFile
// ============================================================================

/// `HRESULT WINAPI MFCreateByteCacheFile(IUnknown *pReserved, IMFByteCacheFile **ppCacheFile)`
pub unsafe extern "win64" fn MFCreateByteCacheFile(
    p_reserved: *mut c_void,
    pp_cache_file: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out(pp_cache_file) else {
        return E_POINTER;
    };
    if !out_span.publish(None, || pp_cache_file.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let reserved = if p_reserved.is_null() {
        None
    } else {
        match GuestComRef::retain_unknown(p_reserved) {
            Ok(r) => Some(r),
            Err(hr) => return hr,
        }
    };

    let state = Arc::new(ByteCacheFileState {
        owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
        _reserved: reserved,
        io_lock: Mutex::new(()),
        inner: Mutex::new(ByteCacheFileInner {
            lifecycle: FileLifecycle::Unopened,
            block_map: None,
            block_size: 0,
            persistent: false,
            clean_header: false,
            free_blocks: Vec::new(),
            free_cont_blocks: Vec::new(),
            seg_cont_blocks: Vec::new(),
            segments: Vec::new(),
        }),
    });

    let raw = match LIVE_CACHE_FILES.alloc(cache_file_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    if !out_span.publish(None, || pp_cache_file.write_unaligned(raw)) {
        if let Some(revoked) = LIVE_CACHE_FILES.revoke(raw) {
            drop(revoked);
        }
        return E_POINTER;
    }
    S_OK
}

#[cfg(test)]
mod tests;
