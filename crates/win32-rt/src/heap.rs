//! Heap: one allocator shared by `HeapAlloc` (all heaps) and the ucrt
//! `malloc` family, because on Windows ucrt allocates from the process heap
//! and code legitimately mixes `malloc` with `HeapFree(GetProcessHeap())`.
//!
//! Each block has a 16-byte header in front of the user pointer storing the
//! requested size (so `HeapSize`/`_msize` are exact) and a magic value used to
//! detect foreign pointers.

// The private heap policies and optional allocation metadata are adapted
// from Wine 12.0-rc2 dlls/ntdll/heap.c. Copyright 1996 Alexandre Julliard,
// 1998 Ulrich Weigand. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ntdll::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_NO_MORE_ENTRIES, STATUS_UNSUCCESSFUL,
};
use crate::types::NTSTATUS;
use crate::kernel32::memory::with_heap_spans;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, Weak};

#[path = "heap/ext.rs"]
mod ext;
#[path = "heap/heap_usage.rs"]
mod heap_usage;
pub use heap_usage::HeapUsage;
#[path = "heap/segment.rs"]
mod segment;

pub use ext::{HeapExtend, RtlExtendHeap, RtlProtectHeap};

const MAGIC: u32 = 0x4157_3248; // "AW2H"
const HDR: usize = 16;

#[repr(C)]
struct Header {
    size: usize,
    magic: u32,
    // Synthetic heap handles use only the high 16 bits. Keep owner and
    // user flags separate so a flag update cannot change heap ownership.
    user_info: u8,
    user_flags: u8,
    heap: u16,
}
const _: () = assert!(std::mem::size_of::<Header>() == HDR);

pub const HEAP_NO_SERIALIZE: u32 = 0x1;
pub const HEAP_GENERATE_EXCEPTIONS: u32 = 0x4;
pub const HEAP_ZERO_MEMORY: u32 = 0x8;
pub const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x10;
pub(crate) const HEAP_ADD_USER_INFO: u32 = 0x100;
pub(crate) const HEAP_USER_FLAGS: u32 = 0xe00;
const INFO_BYTES: usize = 16;

const PROCESS_HEAP_ID: u32 = 0x0001_0000;

/// Fake HANDLE values for heaps: process heap is 0x10000, created heaps
/// count up. They are not entries in the handle table (like Windows, where
/// heap handles are the heap base address).
pub fn process_heap() -> *mut c_void {
    PROCESS_HEAP_ID as usize as *mut c_void
}

// The process heap has no allocation list. Keep a byte count and the
// corresponding guest header/trailer cost without adding a lock or
// touching the host allocator on the hot path. Shadow allocations belong
// to a separate arena and are never published to debug-buffer clients.
#[repr(align(128))]
struct CacheAlignedUsize(AtomicUsize);

impl CacheAlignedUsize {
    const fn new(v: usize) -> Self {
        Self(AtomicUsize::new(v))
    }
}

impl std::ops::Deref for CacheAlignedUsize {
    type Target = AtomicUsize;

    #[inline(always)]
    fn deref(&self) -> &AtomicUsize {
        &self.0
    }
}

static PROCESS_PAYLOAD: CacheAlignedUsize = CacheAlignedUsize::new(0);
static PROCESS_OVERHEAD: CacheAlignedUsize = CacheAlignedUsize::new(0);

// Some APIs accept only their own results for release, but callers may
// also release the same blocks via LocalFree. Retire the association
// before the allocator can recycle the address.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultOwner {
    CredFree,
    SspiIdentity,
}
struct ResultBlock {
    owner: ResultOwner,
    wipe_len: usize,
}
type ResultTable = BTreeMap<usize, ResultBlock>;
static RESULT_COUNT: AtomicUsize = AtomicUsize::new(0);
static RESULTS: Mutex<ResultTable> = Mutex::new(BTreeMap::new());

impl ResultOwner {
    pub(crate) fn register(self, addr: usize) {
        self.register_with_wipe(addr, 0);
    }

    pub(crate) fn register_with_wipe(self, addr: usize, wipe_len: usize) {
        if crate::shadow::heap_on() {
            return;
        }
        let mut results = crate::thread::defer_lock(&RESULTS);
        results.insert(addr, ResultBlock { owner: self, wipe_len });
        RESULT_COUNT.store(results.len(), Ordering::Release);
    }

    // MOVABLE is held by the caller. Raw heap operations bypass MOVABLE,
    // so keep the result identity pinned through validation and retirement.
    pub(crate) unsafe fn free_fixed(self, p: *mut c_void) {
        if crate::shadow::heap_on() || borrowed(p) {
            return;
        }
        let addr = p as usize;
        let mut results = crate::thread::defer_lock(&RESULTS);
        let Some(result) = results.get(&addr) else { return };
        if result.owner != self {
            return;
        }
        let Some(block) = checked_header(p, true) else { return };
        if block.owner != process_heap()
            || crate::kernel32::memory::accessible_host_end(block.ptr as usize, true)
                .is_none_or(|end| end < addr)
        {
            return;
        }
        // Wipe the original extent only. Neither a caller-edited heap
        // header nor an interior pointer specifies the length.
        if result.wipe_len != 0 {
            if block.size != result.wipe_len
                || crate::kernel32::memory::inaccessible(addr, result.wipe_len, true).is_some()
            {
                return;
            }
            for i in 0..result.wipe_len {
                p.cast::<u8>().add(i).write_volatile(0);
            }
        }
        release(block.ptr);
        results.remove(&addr);
        RESULT_COUNT.store(results.len(), Ordering::Release);
    }
}

// Watch caller-owned output ranges across callbacks, including interior
// pointers. HeapSize cannot distinguish a free followed by same-address reuse.
// Normal allocations need no tracking. Releases only take the lock while a
// caller is watching. Lock order: custom heap -> watches -> guest VM.
static WATCH_COUNT: AtomicUsize = AtomicUsize::new(0);
static WATCHES: Mutex<BTreeMap<usize, (usize, usize)>> = Mutex::new(BTreeMap::new());

pub(crate) struct OutputWatch(usize);

/// A guest output borrowed across a callback or a blocking operation.
/// Watch heap retirement even for interior pointers and pin registered
/// mappings by generation for the duration of the final copy.
pub(crate) struct OutputSpan {
    addr: usize,
    len: usize,
    watch: OutputWatch,
    reservation: Option<crate::kernel32::memory::GuestReservation>,
    writable: fn(usize, usize) -> bool,
}

impl OutputSpan {
    pub(crate) unsafe fn capture(
        addr: usize,
        len: usize,
        writable: fn(usize, usize) -> bool,
    ) -> Option<Self> {
        let watch = OutputWatch::new(addr, len)?;
        if !writable(addr, len) {
            return None;
        }
        let reservation = private_output_reservation(addr, len).ok()?;
        Some(Self { addr, len, watch, reservation, writable })
    }

    /// For a mixed direct/staged pair, the VM writer must pin both
    /// generations under one lock rather than nesting two publish calls.
    pub(crate) fn io_watch(&self) -> Option<(&OutputWatch, Option<u64>)> {
        (self.writable)(self.addr, self.len)
            .then(|| (&self.watch, self.reservation.map(|r| r.generation())))
    }

    /// Only copy prepared bytes inside `write`. The heap watch and possibly
    /// the VM lock are held. Neither span can be retired between writes.
    pub(crate) fn publish(&self, other: Option<&Self>, write: impl FnOnce()) -> bool {
        let mut spans = Vec::with_capacity(2);
        for out in std::iter::once(self).chain(other) {
            if !(out.writable)(out.addr, out.len) {
                return false;
            }
            if let Some(token) = out.reservation {
                spans.push((token, out.addr, out.len, true));
            }
        }
        let pin = || {
            if spans.is_empty() {
                write();
                true
            } else {
                crate::kernel32::memory::with_heap_spans(&spans, write).is_some()
            }
        };
        match other {
            Some(out) => self.watch.with_pair(&out.watch, pin),
            None => self.watch.with_live(pin),
        }
        .unwrap_or(false)
    }
}

impl OutputWatch {
    pub(crate) fn new(start: usize, len: usize) -> Option<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        if crate::shadow::heap_on() || len == 0 {
            return None;
        }
        let end = start.checked_add(len)?;
        let mut watches = crate::thread::defer_lock(&WATCHES);
        if watches.len() >= 4096 {
            return None;
        }
        let id = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok()?;
        watches.insert(id, (start, end));
        WATCH_COUNT.fetch_add(1, Ordering::Release);
        Some(Self(id))
    }

    /// The closure must not enter the heap or call guest code.
    pub(crate) fn with_live<T>(&self, write: impl FnOnce() -> T) -> Option<T> {
        let watches = crate::thread::defer_lock(&WATCHES);
        watches.get(&self.0)?;
        Some(write())
    }

    /// The closure must not enter the heap or call guest code.
    pub(crate) fn with_pair<T>(&self, other: &Self, write: impl FnOnce() -> T) -> Option<T> {
        Self::with_all([self, other], write)
    }

    pub(crate) fn with_all<T, const N: usize>(
        outputs: [&Self; N], write: impl FnOnce() -> T,
    ) -> Option<T> {
        let watches = crate::thread::defer_lock(&WATCHES);
        for output in outputs {
            watches.get(&output.0)?;
        }
        Some(write())
    }
}

impl Drop for OutputWatch {
    fn drop(&mut self) {
        let mut watches = crate::thread::defer_lock(&WATCHES);
        watches.remove(&self.0);
        WATCH_COUNT.fetch_sub(1, Ordering::Release);
    }
}

#[inline]
fn retire_range(start: usize, size: usize) {
    if WATCH_COUNT.load(Ordering::Acquire) != 0 && !crate::shadow::heap_on() {
        let end = start.saturating_add(size);
        crate::thread::defer_lock(&WATCHES).retain(|_, (lo, hi)| *lo >= end || *hi <= start);
    }
}

// A readable header does not guarantee we can write the whole slot. Keep
// publishers out during the VM check and invalidate only on a committed
// mutation. Lock order: private heap -> watches -> VM.
fn retire_on_vm_write(start: usize, size: usize, write: impl FnOnce() -> Option<()>) -> Option<()> {
    if WATCH_COUNT.load(Ordering::Acquire) == 0 || crate::shadow::heap_on() {
        return write();
    }
    let mut watches = crate::thread::defer_lock(&WATCHES);
    write()?;
    let end = start.saturating_add(size);
    watches.retain(|_, (lo, hi)| *lo >= end || *hi <= start);
    Some(())
}

// Pin before reading the header. An API-specific release could otherwise
// retire the allocation between header validation and free/realloc. Keep
// the entry through allocator failure and publish removal only on success.
struct ResultPin {
    addr: usize,
    entries: crate::thread::DeferLockGuard<std::sync::MutexGuard<'static, ResultTable>>,
}

impl ResultPin {
    #[inline]
    fn acquire(p: *mut c_void) -> Option<Self> {
        if RESULT_COUNT.load(Ordering::Acquire) == 0 || crate::shadow::heap_on() {
            return None;
        }
        let addr = p as usize;
        let entries = crate::thread::defer_lock(&RESULTS);
        entries.contains_key(&addr).then_some(Self { addr, entries })
    }

    fn retire(mut self) {
        self.entries.remove(&self.addr);
        RESULT_COUNT.store(self.entries.len(), Ordering::Release);
    }
}

// The guest can shrink the apparent size in a process-heap header before
// freeing it. Invalidate interior watches across the actual host allocation.
#[inline]
unsafe fn retire_host_watches(h: *mut Header) {
    if WATCH_COUNT.load(Ordering::Acquire) != 0 && !crate::shadow::heap_on() {
        retire_range(h as usize, libc::malloc_size(h.cast()));
    }
}

pub(crate) const ENTRY_OVERHEAD: usize = HDR;

pub(crate) fn process_heap_usage() -> (usize, usize) {
    let allocated = PROCESS_PAYLOAD.load(Ordering::Relaxed);
    let overhead = PROCESS_OVERHEAD.load(Ordering::Relaxed);
    (allocated, allocated + overhead)
}

pub(crate) fn compact_capacity(handle: *mut c_void, flags: u32) -> Result<usize, NTSTATUS> {
    if crate::shadow::heap_on() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    with_heap(handle, flags, |heap| {
        // Blocks are returned immediately, so there are no deferred
        // frees to drain. A fixed heap has one shared size budget. A
        // growable heap retains no guest free block of a guaranteed size.
        Ok(match heap {
            Some(heap) if heap.limit != usize::MAX => {
                heap.limit.saturating_sub(heap.used).saturating_sub(HDR)
            }
            _ => 0,
        })
    })
}

static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0x0002_0000);

struct PrivateHeap {
    // Process-owned heap for translated x86 bytes. Never selected by an
    // allocation flag supplied by a caller.
    code_heap: bool,
    // A weak snapshot identifies this heap across handle reuse. Only an
    // active enumeration callback or usage snapshot holds an additional strong reference.
    identity: Arc<()>,
    blocks: BTreeMap<usize, Option<segment::BlockMeta>>,
    segments: Vec<segment::HeapSegment>,
    next_seg_id: u64,
    protected: bool,
    destroyed: bool,
    flags: u32,
    owner: Option<(std::thread::ThreadId, u32)>,
    limit: usize,
    used: usize,
}

struct PrivateHeapEntry {
    code_heap: bool,
    flags: u32,
    identity: Weak<()>,
    released: Condvar,
    inner: Mutex<PrivateHeap>,
}

/// Only custom heaps are indexed. The normal process heap allocation
/// path stays lock-free, including in the forked shadow runtime. Distinct
/// private heaps serialize only on their own mutex; lock order is strictly
/// `custom_heaps` -> `PrivateHeapEntry::inner` -> `watches` -> `VM`.
fn custom_heaps() -> &'static RwLock<BTreeMap<u32, Arc<PrivateHeapEntry>>> {
    static M: OnceLock<RwLock<BTreeMap<u32, Arc<PrivateHeapEntry>>>> = OnceLock::new();
    M.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn heap_id(handle: *mut c_void) -> Option<u32> {
    let id = u32::try_from(handle as usize).ok()?;
    (id >= PROCESS_HEAP_ID && id & 0xffff == 0).then_some(id)
}

pub fn create_heap() -> *mut c_void {
    create_with_options(0, usize::MAX)
}

pub(crate) fn create_with_options(flags: u32, limit: usize) -> *mut c_void {
    create_private_heap(flags, limit, false)
}

pub(crate) fn process_code_heap() -> *mut c_void {
    if crate::shadow::heap_on() || !cfg!(target_arch = "aarch64") {
        return null_mut();
    }
    create_private_heap(0x40000, usize::MAX, true)
}

fn create_private_heap(flags: u32, limit: usize, code_heap: bool) -> *mut c_void {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let mut heaps = custom_heaps().write().unwrap_or_else(|e| e.into_inner());
    if code_heap {
        if let Some((&id, _)) = heaps.iter().find(|(_, h)| h.code_heap) {
            return id as usize as *mut c_void;
        }
    }
    // Never overwrite a live allocation set on 32-bit ID wrap.
    for _ in 0..=u16::MAX {
        let id = NEXT_HEAP.fetch_add(0x1_0000, Ordering::Relaxed) as u32;
        if id <= PROCESS_HEAP_ID || heaps.contains_key(&id) {
            continue;
        }
        let identity = Arc::new(());
        let weak_identity = Arc::downgrade(&identity);
        heaps.insert(
            id,
            Arc::new(PrivateHeapEntry {
                code_heap,
                flags,
                identity: weak_identity,
                released: Condvar::new(),
                inner: Mutex::new(PrivateHeap {
                    code_heap,
                    identity,
                    blocks: BTreeMap::new(),
                    segments: Vec::new(),
                    next_seg_id: 1,
                    protected: false,
                    destroyed: false,
                    flags,
                    owner: None,
                    limit,
                    used: 0,
                }),
            }),
        );
        return id as usize as *mut c_void;
    }
    null_mut()
}

pub fn all_heaps() -> Vec<*mut c_void> {
    let mut v = vec![process_heap()];
    let _defer = crate::thread::TerminateDeferGuard::enter();
    for &id in custom_heaps().read().unwrap_or_else(|e| e.into_inner()).keys() {
        v.push(id as usize as *mut c_void);
    }
    v
}

/// Visit the process heap first, then the private heaps live at entry.
/// A previous callback may have destroyed a later heap, created new ones,
/// or recursively enumerated. Never retain the registry lock across a call.
pub(crate) fn enumerate_heaps(mut visit: impl FnMut(*mut c_void) -> NTSTATUS) -> NTSTATUS {
    if crate::shadow::heap_on() {
        return STATUS_NOT_SUPPORTED;
    }
    let mut snapshot = Vec::new();
    {
        let _defer = crate::thread::TerminateDeferGuard::enter();
        let heaps = custom_heaps().read().unwrap_or_else(|e| e.into_inner());
        if snapshot.try_reserve_exact(heaps.len()).is_err() {
            return STATUS_NO_MEMORY;
        }
        for (&id, entry) in heaps.iter() {
            snapshot.push((id, entry.identity.clone()));
        }
    }
    let mut status = visit(process_heap());
    for (id, original) in snapshot {
        if status < 0 {
            break;
        }
        // A handle can wrap to a new heap with the same ID. Compare the
        // retained identity and pin it in the same section as destruction.
        let _pin = {
            let _defer = crate::thread::TerminateDeferGuard::enter();
            let heaps = custom_heaps().read().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = heaps.get(&id) else { continue };
            if original.as_ptr() != entry.identity.as_ptr() {
                continue;
            }
            let Some(pin) = entry.identity.upgrade() else { continue };
            pin
        };
        status = visit(id as usize as *mut c_void);
    }
    status
}

/// Preserve kernel32's existing process-heap compatibility mode. Private
/// heaps use the standard allocator with no Windows LFH frontend.
pub(crate) fn compatibility(handle: *mut c_void) -> Option<(u32, u32)> {
    if handle == process_heap() {
        return Some((0, 2));
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let map = custom_heaps().read().unwrap_or_else(|e| e.into_inner());
    let entry = map.get(&heap_id(handle)?)?;
    Some((entry.flags, 0))
}

// Explicit process locks gate the public Heap* and Rtl*Heap calls. Keep
// raw CRT allocation and allocator-internal operations out of this lock:
// they run while holding unrelated runtime locks. When no process lock is
// requested, the public process heap fast path needs just an atomic read.
static PROCESS_GATE: crate::sync::ReentrantLock = crate::sync::ReentrantLock::new();
static PROCESS_LOCKS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn lock_heap(handle: *mut c_void) -> bool {
    if crate::shadow::heap_on() {
        return false;
    }
    if handle == process_heap() {
        let _defer = crate::thread::TerminateDeferGuard::enter();
        PROCESS_LOCKS.fetch_add(1, Ordering::AcqRel);
        PROCESS_GATE.lock();
        return true;
    }
    with_heap(handle, 0, |heap| {
        let heap = heap.ok_or(STATUS_INVALID_HANDLE)?;
        if heap.flags & HEAP_NO_SERIALIZE == 0 {
            let depth = heap.owner.map_or(0, |(_, depth)| depth);
            let depth = depth.checked_add(1).ok_or(STATUS_UNSUCCESSFUL)?;
            heap.owner = Some((std::thread::current().id(), depth));
        }
        Ok(())
    })
    .is_ok()
}

pub(crate) fn unlock_heap(handle: *mut c_void) -> bool {
    if crate::shadow::heap_on() {
        return false;
    }
    if handle == process_heap() {
        let _defer = crate::thread::TerminateDeferGuard::enter();
        if !PROCESS_GATE.unlock() {
            return false;
        }
        PROCESS_LOCKS.fetch_sub(1, Ordering::AcqRel);
        return true;
    }
    // A foreign unlock must fail immediately, even on a serialized heap.
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(id) = heap_id(handle) else {
        return false;
    };
    let Some(entry) = custom_heaps()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
    else {
        return false;
    };
    let mut heap = entry.inner.lock().unwrap_or_else(|e| e.into_inner());
    if heap.destroyed {
        return false;
    }
    if heap.flags & HEAP_NO_SERIALIZE != 0 {
        return true;
    }
    let Some((thread, depth)) = heap.owner else {
        return false;
    };
    if thread != std::thread::current().id() {
        return false;
    }
    if depth == 1 {
        heap.owner = None;
        entry.released.notify_all();
    } else {
        heap.owner = Some((thread, depth - 1));
    }
    true
}

/// Honor explicit process-heap locks around a guest-facing memory operation.
/// Acquire this before MOVABLE, and pass HEAP_NO_SERIALIZE for nested heap
/// accesses under that table. The action must not invoke guest callbacks.
/// Shadow children cannot wait on a lock inherited from another thread.
#[inline]
pub(crate) fn with_process_heap_gate<T>(action: impl FnOnce() -> T) -> T {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    if PROCESS_LOCKS.load(Ordering::Acquire) != 0 && !crate::shadow::heap_on() {
        PROCESS_GATE.with_lock(action)
    } else {
        action()
    }
}

// Keep membership and accounting changes in one critical section. Never
// call guest code. VM-backed segments take the VM lock last, for short copies.
// A thread blocked behind HeapLock releases the entire map while waiting.
fn with_heap<T>(
    handle: *mut c_void,
    flags: u32,
    action: impl FnOnce(Option<&mut PrivateHeap>) -> Result<T, NTSTATUS>,
) -> Result<T, NTSTATUS> {
    if handle == process_heap() && flags & HEAP_NO_SERIALIZE == 0 {
        return with_process_heap_gate(|| action(None));
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    if handle == process_heap() {
        return action(None);
    }
    let id = heap_id(handle).ok_or(STATUS_INVALID_HANDLE)?;
    let entry = {
        let map = custom_heaps().read().unwrap_or_else(|e| e.into_inner());
        Arc::clone(map.get(&id).ok_or(STATUS_INVALID_HANDLE)?)
    };
    if entry.code_heap && crate::shadow::heap_on() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let mut heap = entry.inner.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if heap.destroyed {
            return Err(STATUS_INVALID_HANDLE);
        }
        if flags & HEAP_NO_SERIALIZE != 0
            || heap
                .owner
                .is_none_or(|(owner, _)| owner == std::thread::current().id())
        {
            return action(Some(&mut heap));
        }
        heap = entry.released.wait(heap).unwrap_or_else(|e| e.into_inner());
    }
}

fn bytes(size: usize, user_info: bool) -> Option<usize> {
    size.checked_add(HDR + if user_info { INFO_BYTES } else { 0 })
        .filter(|&bytes| bytes <= isize::MAX as usize)
}

fn resized_usage(heap: &PrivateHeap, old: usize, new: usize) -> Result<usize, NTSTATUS> {
    heap.used
        .checked_sub(old)
        .and_then(|n| n.checked_add(new))
        .filter(|&n| n <= heap.limit)
        .ok_or(STATUS_NO_MEMORY)
}

pub unsafe fn alloc_in(heap_handle: *mut c_void, size: usize, zero: bool) -> *mut c_void {
    let flags = if zero { HEAP_ZERO_MEMORY } else { 0 };
    alloc_with_flags(heap_handle, size, flags).unwrap_or(null_mut())
}

pub(crate) unsafe fn alloc_with_flags(
    handle: *mut c_void,
    size: usize,
    flags: u32,
) -> Result<*mut c_void, NTSTATUS> {
    with_heap(handle, flags, |heap| {
        if let Some(heap) = heap {
            segment::check_writable_heap(heap.protected)?;
            let flags = flags | heap.flags;
            let total = bytes(size, flags & HEAP_ADD_USER_INFO != 0).ok_or(STATUS_NO_MEMORY)?;
            let used = resized_usage(heap, 0, total)?;
            let id = (handle as usize >> 16) as u16;
            if crate::shadow::heap_on() {
                let p = alloc_block(id, size, flags, total);
                if p.is_null() {
                    return Err(STATUS_NO_MEMORY);
                }
                heap.blocks.insert(p as usize, None);
                heap.used = used;
                crate::ntdll::rtl_heap_ext::on_heap_alloc(handle, p, size, flags);
                return Ok(p);
            }
            let slot_len = segment::slot_bytes(total).ok_or(STATUS_NO_MEMORY)?;
            let (user_addr, meta) = alloc_in_vm_segments(heap, id, size, flags, slot_len)?;
            heap.blocks.insert(user_addr, Some(meta));
            segment::register_private_block(user_addr, handle as usize as u32, meta);
            heap.used = used;
            let p = user_addr as *mut c_void;
            crate::ntdll::rtl_heap_ext::on_heap_alloc(handle, p, size, flags);
            return Ok(p);
        }
        let total = bytes(size, flags & HEAP_ADD_USER_INFO != 0).ok_or(STATUS_NO_MEMORY)?;
        let p = alloc_block(0, size, flags, total);
        if p.is_null() {
            return Err(STATUS_NO_MEMORY);
        }
        Ok(p)
    })
}

unsafe fn alloc_in_vm_segments(
    heap: &mut PrivateHeap,
    id: u16,
    size: usize,
    flags: u32,
    slot_len: usize,
) -> Result<(usize, segment::BlockMeta), NTSTATUS> {
    if !heap.code_heap {
        for seg in &mut heap.segments {
            if let Some(hit) = seg.try_alloc(id, size, flags, slot_len) {
                return Ok(hit);
            }
        }
    }
    segment::check_segment_capacity(heap.segments.len())?;
    let seg_id = heap.next_seg_id;
    heap.next_seg_id = heap.next_seg_id.wrapping_add(1);
    let mut seg = if heap.code_heap {
        // Charge complete host mappings, including retained slack after a
        // shrink and both reservations during a move. Bound the commit before
        // the VM creates page records or HEAP_ZERO_MEMORY touches any pages.
        const CODE_HEAP_BUDGET: usize = 256 << 20;
        let available = heap.segments.iter().fold(CODE_HEAP_BUDGET, |free, s| {
            free.saturating_sub(s.reservation().size())
        });
        if slot_len > available {
            return Err(STATUS_NO_MEMORY);
        }
        segment::HeapSegment::new_code_block(seg_id, slot_len)?
    } else {
        let existing_owned = heap.segments.iter().filter(|s| !s.is_user()).count();
        let reserve = segment::choose_owned_reserve(heap.limit, existing_owned, slot_len)
            .ok_or(STATUS_NO_MEMORY)?;
        segment::HeapSegment::new_owned(seg_id, reserve, slot_len)?
    };
    let Some(hit) = seg.try_alloc(id, size, flags, slot_len) else {
        let _ = crate::kernel32::memory::release_guest_owned(seg.reservation());
        return Err(STATUS_NO_MEMORY);
    };
    heap.segments.push(seg);
    Ok(hit)
}

pub unsafe fn destroy_heap(heap_handle: *mut c_void) -> bool {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(id) = heap_id(heap_handle).filter(|&id| id != PROCESS_HEAP_ID) else {
        return false;
    };
    let (identity, segments, blocks, protected) = {
        let mut heaps = custom_heaps().write().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = heaps.get(&id).cloned() else {
            return false;
        };
        if entry.code_heap {
            return false;
        }
        let mut heap = entry.inner.lock().unwrap_or_else(|e| e.into_inner());
        if heap.destroyed || heap.owner.is_some() || Arc::strong_count(&heap.identity) != 1 {
            return false;
        }
        heap.destroyed = true;
        heaps.remove(&id);
        for seg in &heap.segments {
            retire_range(seg.base(), seg.reserved_size());
        }
        segment::unregister_private_blocks(id, heap.blocks.keys().copied());
        crate::ntdll::rtl_heap_ext::on_heap_destroy(heap_handle);
        let identity = Arc::clone(&heap.identity);
        let segments = std::mem::take(&mut heap.segments);
        let blocks = std::mem::take(&mut heap.blocks);
        let protected = heap.protected;
        entry.released.notify_all();
        (identity, segments, blocks, protected)
    };
    heap_usage::retire_sessions(&identity);
    if !segments.is_empty() {
        // Keep extensions claimed until the last header write is complete.
        let bases: Vec<_> = segments.iter().filter(|s| s.is_user()).map(|s| s.base()).collect();
        segment::release_destroyed_segments(segments, protected, &blocks);
        segment::release_user_segment_ranges(bases);
    }
    for (ptr, meta) in blocks {
        if meta.is_some() {
            continue;
        }
        let p = ptr as *mut c_void;
        if let Some(h) = header(p).filter(|h| h.owner == heap_handle) {
            release(h.ptr);
        }
    }
    true
}

/// Return the next live user pointer and requested size in the given heap.
pub unsafe fn walk_next(heap_handle: *mut c_void, prev_ptr: *const c_void) -> Option<(*mut c_void, usize)> {
    walk_checked(heap_handle, prev_ptr)
        .ok()
        .map(|(ptr, size, _)| (ptr, size))
}

pub(crate) unsafe fn walk_checked(
    handle: *mut c_void,
    previous: *const c_void,
) -> Result<(*mut c_void, usize, u8), NTSTATUS> {
    with_heap(handle, 0, |heap| {
        let heap = heap.ok_or(STATUS_NOT_SUPPORTED)?;
        let next = if previous.is_null() {
            heap.blocks.first_key_value()
        } else {
            let addr = previous as usize;
            if !heap.blocks.contains_key(&addr) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            heap.blocks
                .range((std::ops::Bound::Excluded(addr), std::ops::Bound::Unbounded))
                .next()
        };
        let (&addr, &meta) = next.ok_or(STATUS_NO_MORE_ENTRIES)?;
        let ptr = addr as *mut c_void;
        let h = checked_header_with_meta(ptr, true, meta.map(|m| (handle as usize as u32, m)))
            .filter(|h| h.owner == handle)
            .ok_or(STATUS_UNSUCCESSFUL)?;
        Ok((ptr, h.size, (h.total - h.size) as u8))
    })
}

/// Sum live private-heap allocations and committed backing slots. The process
/// heap does not maintain an index, and a shadow arena cannot report extents.
pub(crate) unsafe fn summary(handle: *mut c_void) -> Result<(usize, usize), NTSTATUS> {
    summary_with_flags(handle, 0)
}

pub(crate) unsafe fn summary_with_flags(handle: *mut c_void, flags: u32) -> Result<(usize, usize), NTSTATUS> {
    if crate::shadow::heap_on() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    with_heap(handle, flags, |heap| {
        let heap = heap.ok_or(STATUS_NOT_SUPPORTED)?;
        let (mut allocated, mut committed, mut used) = (0usize, 0usize, 0usize);
        for (&addr, &meta) in &heap.blocks {
            let h = checked_header_with_meta(addr as *mut c_void, true, meta.map(|m| (handle as usize as u32, m)))
                .filter(|h| h.owner == handle)
                .ok_or(STATUS_UNSUCCESSFUL)?;
            allocated = allocated.checked_add(h.size).ok_or(STATUS_UNSUCCESSFUL)?;
            let extent = meta.map_or_else(|| libc::malloc_size(h.ptr.cast()), |m| m.slot_len);
            committed = committed.checked_add(extent).ok_or(STATUS_UNSUCCESSFUL)?;
            used = used.checked_add(h.total).ok_or(STATUS_UNSUCCESSFUL)?;
        }
        if used != heap.used || used > heap.limit {
            return Err(STATUS_UNSUCCESSFUL);
        }
        Ok((allocated, committed))
    })
}

pub unsafe fn alloc(size: usize, zero: bool) -> *mut c_void {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(total) = bytes(size, false) else {
        return null_mut();
    };
    alloc_block(0, size, if zero { HEAP_ZERO_MEMORY } else { 0 }, total)
}

/// A process-heap block lent to a guest by an API with its own destructor.
/// Size queries use the normal heap header, but only this owner may retire
/// the block. Neither the header nor a guest-visible list is proof of ownership.
pub(crate) struct ProcessView {
    address: usize,
    size: usize,
}

// Keep ordinary CRT frees off the registry mutex. A bucket collision only
// causes a lookup; it never changes whether an allocation can be freed.
static VIEW_BUCKETS: [AtomicUsize; 4096] = [const { AtomicUsize::new(0) }; 4096];
static VIEWS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

fn view_bucket(addr: usize) -> &'static AtomicUsize {
    &VIEW_BUCKETS[((addr >> 4) ^ (addr >> 16)) % VIEW_BUCKETS.len()]
}

pub(crate) fn borrowed(p: *mut c_void) -> bool {
    let addr = p as usize;
    view_bucket(addr).load(Ordering::Acquire) != 0
        && !crate::shadow::heap_on()
        && VIEWS.lock().unwrap().contains_key(&addr)
}

impl ProcessView {
    pub(crate) fn wide(units: &[u16]) -> Option<Self> {
        let view = Self::new(units.len().checked_add(1)?.checked_mul(2)?)?;
        // New blocks are zero-filled, including the trailing WCHAR.
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), view.as_ptr().cast(), units.len());
        }
        Some(view)
    }

    pub(crate) fn new(size: usize) -> Option<Self> {
        if crate::shadow::heap_on() {
            return None;
        }
        let address = unsafe { alloc(size, true) } as usize;
        if address == 0 {
            return None;
        }
        VIEWS.lock().unwrap().insert(address, size);
        view_bucket(address).fetch_add(1, Ordering::Release);
        Some(Self { address, size })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.address as *mut c_void
    }
}

impl Drop for ProcessView {
    fn drop(&mut self) {
        let mut views = VIEWS.lock().unwrap();
        if views.remove(&self.address) != Some(self.size) {
            return;
        }
        retire_range(self.address, self.size);
        // Use the original allocation size, never a guest-edited header.
        unsafe { libc::free((self.address - HDR) as *mut c_void) };
        PROCESS_PAYLOAD.fetch_sub(self.size, Ordering::Relaxed);
        PROCESS_OVERHEAD.fetch_sub(HDR, Ordering::Relaxed);
        view_bucket(self.address).fetch_sub(1, Ordering::Release);
    }
}

unsafe fn alloc_block(id: u16, size: usize, flags: u32, total: usize) -> *mut c_void {
    let shadow = crate::shadow::heap_on();
    let base = if shadow {
        crate::shadow::bump(total)
    } else if flags & HEAP_ZERO_MEMORY != 0 {
        libc::calloc(1, total) as *mut u8
    } else {
        libc::malloc(total) as *mut u8
    };
    if base.is_null() {
        return null_mut();
    }
    let h = base as *mut Header;
    h.write_unaligned(Header {
        size,
        magic: MAGIC,
        user_info: (flags & HEAP_ADD_USER_INFO != 0) as u8,
        user_flags: ((flags & HEAP_USER_FLAGS) >> 8) as u8,
        heap: id,
    });
    if flags & HEAP_ADD_USER_INFO != 0 {
        base.add(HDR + size).write_bytes(0, INFO_BYTES);
    }
    if id == 0 && !shadow {
        PROCESS_OVERHEAD.fetch_add(total - size, Ordering::Relaxed);
        PROCESS_PAYLOAD.fetch_add(size, Ordering::Relaxed);
    }
    base.add(HDR) as *mut c_void
}

unsafe fn owner(h: *mut Header) -> *mut c_void {
    match addr_of!((*h).heap).read_unaligned() {
        0 => process_heap(),
        id => ((id as usize) << 16) as *mut c_void,
    }
}

unsafe fn block_bytes(h: *mut Header) -> usize {
    // Only called on checked headers.
    let info = addr_of!((*h).user_info).read_unaligned();
    HDR + addr_of!((*h).size).read_unaligned() + if info != 0 { INFO_BYTES } else { 0 }
}

// VM-backed headers can disappear after a probe. Use the checked fields for
// accounting and pin the original reservation again before accessing `ptr`.
struct CheckedHeader {
    ptr: *mut Header,
    owner: *mut c_void,
    size: usize,
    total: usize,
    meta: Option<segment::BlockMeta>,
}

/// Guest callers pass arbitrary addresses to HeapSize, HeapValidate,
/// GlobalHandle and resource decoders. A plausible magic value inside
/// another object does not make an interior pointer an allocation.
unsafe fn checked_header_with_meta(
    p: *mut c_void,
    probe: bool,
    known: Option<(u32, segment::BlockMeta)>,
) -> Option<CheckedHeader> {
    checked_header_inner(p, probe, !probe, known)
}

unsafe fn checked_header_inner(
    p: *mut c_void,
    probe: bool,
    write_host: bool,
    known: Option<(u32, segment::BlockMeta)>,
) -> Option<CheckedHeader> {
    let addr = p as usize;
    let base = addr.checked_sub(HDR)?;
    if base == 0 || base & 15 != 0 {
        return None;
    }
    let shadow = crate::shadow::heap_on();
    let (capacity, private) = if let Some((id, meta)) = known {
        (meta.slot_len, Some((id, meta)))
    } else if shadow {
        // Forked shadow runs can hold both arena and inherited process
        // blocks. Never enter the host allocator or acquire a lock there.
        (usize::MAX - base, None)
    } else {
        // Darwin reports the allocation extent (including any padding)
        // only for a block start. No global lock on the process heap.
        let host_extent = libc::malloc_size(base as *const c_void);
        if host_extent >= HDR {
            (host_extent, None)
        } else {
            // Fall back to the VM-backed private-heap block index.
            let entry = segment::lookup_private_block(addr)?;
            (entry.1.slot_len, Some(entry))
        }
    };
    let h = base as *mut Header;
    let fields = if let Some((_, meta)) = private {
        with_heap_spans(&[(meta.reservation, base, HDR, false)], || h.read_unaligned())?
    } else {
        let need_host_check = if shadow {
            true
        } else {
            probe && crate::kernel32::memory::has_protected_host_malloc_pages()
        };
        if need_host_check && crate::kernel32::memory::accessible_host_end(base, write_host)? < addr {
            return None;
        }
        h.read_unaligned()
    };
    let info = fields.user_info;
    let size = fields.size;
    let total = bytes(size, info != 0)?;
    if fields.magic != MAGIC || info > 1 || fields.heap == 1 || total > capacity {
        return None;
    }
    let id = (fields.heap as u32) << 16;
    if private.is_some_and(|(expected, _)| id != expected) || (!shadow && private.is_none() && id != 0) {
        return None;
    }
    if shadow && info != 0 {
        let tail = addr.checked_add(size)?;
        if crate::kernel32::memory::accessible_host_end(tail, !probe)? < tail.checked_add(INFO_BYTES)? {
            return None;
        }
    }
    Some(CheckedHeader {
        ptr: h, size, total, meta: private.map(|(_, m)| m),
        owner: if id == 0 { process_heap() } else { id as usize as *mut c_void },
    })
}

unsafe fn checked_header(p: *mut c_void, probe: bool) -> Option<CheckedHeader> {
    checked_header_with_meta(p, probe, None)
}

pub(crate) unsafe fn private_output_reservation(
    addr: usize,
    len: usize,
) -> Result<Option<crate::kernel32::memory::GuestReservation>, ()> {
    let Some((base, id, meta)) = segment::containing_private_block(addr) else {
        use crate::kernel32::memory;
        let last = addr.checked_add(len.checked_sub(1).ok_or(())?).ok_or(())?;
        // A registered VM range must be pinnable. Never fall back to checking
        // raw address permissions after a guest unmap/remap across a callback.
        if memory::registered_view_pair(addr, last).iter().any(Option::is_some) {
            return memory::borrow_heap_range(addr, len).map(Some).ok_or(());
        }
        return Ok(None);
    };
    let header = checked_header_with_meta(base as *mut c_void, true, Some((id, meta))).ok_or(())?;
    if (addr - base).checked_add(len).ok_or(())? > header.size {
        return Err(());
    }
    Ok(Some(meta.reservation))
}

unsafe fn header(p: *mut c_void) -> Option<CheckedHeader> {
    checked_header(p, false)
}

pub unsafe fn is_ours(p: *mut c_void) -> bool {
    checked_header(p, true).is_some()
}

unsafe fn with_block<T>(
    handle: *mut c_void,
    flags: u32,
    p: *mut c_void,
    retire_on_success: bool,
    action: impl FnOnce(CheckedHeader, Option<&mut PrivateHeap>) -> Result<T, NTSTATUS>,
) -> Result<T, NTSTATUS> {
    with_block_access(handle, flags, p, retire_on_success, false, action)
}

unsafe fn with_block_access<T>(
    handle: *mut c_void,
    flags: u32,
    p: *mut c_void,
    retire_on_success: bool,
    require_write: bool,
    action: impl FnOnce(CheckedHeader, Option<&mut PrivateHeap>) -> Result<T, NTSTATUS>,
) -> Result<T, NTSTATUS> {
    with_heap(handle, flags, |heap| {
        let pin = if retire_on_success && heap.is_none() {
            ResultPin::acquire(p)
        } else {
            None
        };
        let known = if let Some(h) = heap.as_ref() {
            let Some(&meta) = h.blocks.get(&(p as usize)) else {
                return Err(STATUS_INVALID_PARAMETER);
            };
            meta.map(|m| (handle as usize as u32, m))
        } else {
            None
        };
        let write_host = require_write && heap.is_none() && !crate::shadow::heap_on();
        let h = checked_header_inner(p, true, write_host, known)
            .filter(|h| h.owner == handle)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        let result = action(h, heap)?;
        if let Some(pin) = pin {
            pin.retire();
        }
        Ok(result)
    })
}

unsafe fn release(h: *mut Header) {
    retire_host_watches(h);
    addr_of_mut!((*h).magic).write_unaligned(0xDEAD_BEEF);
    if !crate::shadow::heap_on() {
        if owner(h) == process_heap() {
            let size = addr_of!((*h).size).read_unaligned();
            PROCESS_PAYLOAD.fetch_sub(size, Ordering::Relaxed);
            PROCESS_OVERHEAD.fetch_sub(block_bytes(h) - size, Ordering::Relaxed);
        }
        libc::free(h.cast());
    }
}

pub(crate) unsafe fn free_in(handle: *mut c_void, flags: u32, p: *mut c_void) -> bool {
    if p.is_null() {
        return true;
    }
    if borrowed(p) {
        return false;
    }
    let result = with_block_access(handle, flags, p, true, true, |block, heap| {
        let h = block.ptr;
        if let Some(heap) = heap {
            segment::check_writable_heap(heap.protected)?;
            let meta = heap.blocks.get(&(p as usize)).copied().flatten();
            let used = heap
                .used
                .checked_sub(block.total)
                .ok_or(STATUS_UNSUCCESSFUL)?;
            let mut overflow = None;
            if let Some(meta) = meta {
                let seg = heap
                    .segments
                    .iter_mut()
                    .find(|s| s.id == meta.seg_id)
                    .ok_or(STATUS_UNSUCCESSFUL)?;
                if retire_on_vm_write(h as usize, meta.slot_len, || {
                    seg.with_rw(meta.offset, HDR, || {
                        addr_of_mut!((*h).magic).write_unaligned(0xDEAD_BEEF);
                    })
                }).is_none()
                {
                    return Err(STATUS_ACCESS_VIOLATION);
                }
                seg.insert_free(meta.offset, meta.slot_len);
                seg.live_count = seg.live_count.saturating_sub(1);
                overflow = segment::take_releasable_overflow(&mut heap.segments, meta.seg_id, heap.code_heap);
            } else {
                release(h);
            }
            heap.used = used;
            heap.blocks.remove(&(p as usize));
            segment::unregister_private_block(p as usize);
            crate::ntdll::rtl_heap_ext::on_heap_free(handle, p);
            return Ok(overflow);
        }
        if crate::shadow::heap_on()
            && crate::kernel32::memory::accessible_host_end(h as usize, true)
                .is_none_or(|end| end < h as usize + HDR)
        {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        release(h);
        Ok(None)
    });
    match result {
        Ok(overflow) => {
            if let Some(res) = overflow {
                let _ = crate::kernel32::memory::release_guest_owned(res);
            }
            true
        }
        Err(_) => false,
    }
}

pub unsafe fn free(p: *mut c_void) -> bool {
    if p.is_null() {
        return true;
    }
    if borrowed(p) {
        return false;
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let pin = ResultPin::acquire(p);
    let Some(h) = header(p) else {
        log::error!("heap free of foreign/corrupt pointer {p:p} (caller should crash on Windows too); leaking");
        return false;
    };
    let handle = h.owner;
    if handle == process_heap() {
        release(h.ptr);
        if let Some(pin) = pin {
            pin.retire();
        }
        true
    } else {
        drop(pin);
        free_in(handle, 0, p)
    }
}

pub unsafe fn size(p: *mut c_void) -> Option<usize> {
    checked_header(p, true).map(|h| h.size)
}

pub(crate) unsafe fn size_in(handle: *mut c_void, flags: u32, p: *const c_void) -> Option<usize> {
    with_block(handle, flags, p.cast_mut(), false, |h, _| {
        Ok(h.size)
    })
    .ok()
}

unsafe fn user_slot(ptr: *mut c_void, size: usize) -> *mut *mut c_void {
    ptr.cast::<u8>().add(size + 8).cast()
}

/// Publish the initial back-pointer of a new Local/Global allocation.
/// The caller must exclusively own an unpublished block allocated with
/// HEAP_ADD_USER_INFO and pass the exact requested payload size.
pub(crate) unsafe fn init_user_value(ptr: *mut c_void, size: usize, user: *mut c_void) {
    user_slot(ptr, size).write_unaligned(user);
}

// User values occupy the second word of the optional, possibly unaligned
// 16-byte tail. Storing it in the allocation avoids a side table whose key
// could survive a HeapFree, CRT free, address reuse or HeapDestroy.
pub(crate) unsafe fn user_info(
    handle: *mut c_void,
    flags: u32,
    p: *mut c_void,
    value: Option<*mut c_void>,
    change: Option<(u32, u32)>,
) -> Result<(Option<*mut c_void>, u32), NTSTATUS> {
    static PROCESS_INFO: Mutex<()> = Mutex::new(());
    let write = value.is_some() || change.is_some();
    with_block(handle, flags, p, false, |block, heap| {
        if write && heap.as_ref().is_some_and(|h| h.protected) {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        let _guard =
            (heap.is_none() && !crate::shadow::heap_on()).then(|| crate::thread::defer_lock(&PROCESS_INFO));
        let access = || {
        let h = block.ptr;
        let bits = addr_of_mut!((*h).user_flags);
        let old = ((bits.read_unaligned() as u32) << 8) & HEAP_USER_FLAGS;
        if block.total == HDR + block.size {
            return if write {
                Err(STATUS_INVALID_PARAMETER)
            } else {
                Ok((None, old))
            };
        }
        let slot = user_slot(p, block.size);
        let end = crate::kernel32::memory::accessible_host_end(slot as usize, value.is_some());
        if end.is_none_or(|end| end < slot as usize + 8) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if let Some(value) = value {
            slot.write_unaligned(value);
            return Ok((Some(value), old));
        }
        let new = if let Some((clear, set)) = change {
            if crate::kernel32::memory::accessible_host_end(bits as usize, true).is_none() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let new = (old & !clear) | set;
            bits.write_unaligned((new >> 8) as u8);
            new
        } else {
            old
        };
        Ok((Some(slot.read_unaligned()), new))
        };
        if let Some(meta) = block.meta {
            with_heap_spans(&[(meta.reservation, block.ptr as usize, block.total, write)], access)
                .ok_or(STATUS_ACCESS_VIOLATION)?
        } else {
            access()
        }
    })
}

pub unsafe fn realloc(p: *mut c_void, new_size: usize, zero: bool, in_place_only: bool) -> *mut c_void {
    if p.is_null() {
        return alloc(new_size, zero);
    }
    if borrowed(p) {
        return null_mut();
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let pin = ResultPin::acquire(p);
    let Some(h) = header(p) else {
        log::error!("heap realloc of foreign pointer {p:p}");
        return null_mut();
    };
    let mut flags = if zero { HEAP_ZERO_MEMORY } else { 0 };
    if in_place_only {
        flags |= HEAP_REALLOC_IN_PLACE_ONLY;
    }
    let handle = h.owner;
    if handle == process_heap() {
        let Ok(np) = realloc_block(h.ptr, None, p, new_size, flags) else {
            return null_mut();
        };
        if let Some(pin) = pin {
            pin.retire();
        }
        np
    } else {
        drop(pin);
        realloc_with_flags(handle, p, new_size, flags).unwrap_or(null_mut())
    }
}

pub(crate) unsafe fn realloc_with_flags(
    handle: *mut c_void,
    p: *mut c_void,
    new_size: usize,
    flags: u32,
) -> Result<*mut c_void, NTSTATUS> {
    if borrowed(p) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut overflow = None;
    let out = with_block(handle, flags, p, true, |h, heap| match heap {
        Some(heap) => {
            segment::check_writable_heap(heap.protected)?;
            if !crate::shadow::heap_on() {
                let (np, rel) = realloc_vm_block(handle, h, heap, p, new_size, flags)?;
                overflow = rel;
                return Ok(np);
            }
            realloc_block(h.ptr, Some(heap), p, new_size, flags)
        }
        None => realloc_block(h.ptr, None, p, new_size, flags),
    });
    if let Some(res) = overflow {
        let _ = crate::kernel32::memory::release_guest_owned(res);
    }
    out
}

unsafe fn realloc_vm_block(
    handle: *mut c_void,
    block: CheckedHeader,
    heap: &mut PrivateHeap,
    p: *mut c_void,
    new_size: usize,
    flags: u32,
) -> Result<(*mut c_void, Option<crate::kernel32::memory::GuestReservation>), NTSTATUS> {
    let flags = flags | heap.flags;
    let h = block.ptr;
    let old = block.size;
    let old_total = block.total;
    let info = flags & HEAP_ADD_USER_INFO != 0;
    let total = bytes(new_size, info).ok_or(STATUS_NO_MEMORY)?;
    let used = resized_usage(heap, old_total, total)?;
    let old_info = old_total != HDR + old;
    let in_place = flags & HEAP_REALLOC_IN_PLACE_ONLY != 0;
    let old_meta = heap
        .blocks
        .get(&(p as usize))
        .copied()
        .flatten()
        .ok_or(STATUS_UNSUCCESSFUL)?;
    let new_slot_len = segment::slot_bytes(total).ok_or(STATUS_NO_MEMORY)?;

    if in_place && (new_size > old || total > old_total) {
        return Err(STATUS_NO_MEMORY);
    }

    if in_place || new_slot_len <= old_meta.slot_len {
        let seg = heap
            .segments
            .iter_mut()
            .find(|s| s.id == old_meta.seg_id)
            .ok_or(STATUS_UNSUCCESSFUL)?;
        let update = || {
            addr_of_mut!((*h).size).write_unaligned(new_size);
            addr_of_mut!((*h).user_info).write_unaligned(info as u8);
            addr_of_mut!((*h).user_flags).write_unaligned(((flags & HEAP_USER_FLAGS) >> 8) as u8);
            if new_size > old {
                let exposed = new_size - old;
                let clear = if flags & HEAP_ZERO_MEMORY != 0 {
                    exposed
                } else if old_info {
                    exposed.min(INFO_BYTES)
                } else {
                    0
                };
                p.cast::<u8>().add(old).write_bytes(0, clear);
            }
            if info {
                p.cast::<u8>().add(new_size).write_bytes(0, INFO_BYTES);
            }
        };
        if retire_on_vm_write(h as usize, old_meta.slot_len, || {
            seg.with_rw(old_meta.offset, old_meta.slot_len, update)
        }).is_none() {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        seg.shrink_live_in_place(old_meta.offset, old_meta.slot_len, new_slot_len);
        let new_meta = segment::BlockMeta {
            slot_len: new_slot_len,
            ..old_meta
        };
        heap.blocks.insert(p as usize, Some(new_meta));
        segment::register_private_block(p as usize, handle as usize as u32, new_meta);
        heap.used = used;
        crate::ntdll::rtl_heap_ext::on_heap_realloc(handle, p, p, old, new_size, flags);
        return Ok((p, None));
    }

    // Grow by allocating a new VM-backed slot, copying payload, and freeing old slot.
    let id = (handle as usize >> 16) as u16;
    let (np_addr, new_meta) = alloc_in_vm_segments(heap, id, new_size, flags, new_slot_len)?;
    let np = np_addr as *mut c_void;
    let copy_len = old.min(new_size);
    let copied = retire_on_vm_write(h as usize, old_meta.slot_len, || {
        with_heap_spans(&[
            (old_meta.reservation, h as usize, old_meta.slot_len, true),
            (new_meta.reservation, np_addr - HDR, new_meta.slot_len, true),
        ], || {
            if copy_len > 0 {
                std::ptr::copy_nonoverlapping(p.cast::<u8>(), np.cast::<u8>(), copy_len);
            }
            if new_size > old && flags & HEAP_ZERO_MEMORY == 0 && old_info {
                let clear = (new_size - old).min(INFO_BYTES);
                np.cast::<u8>().add(old).write_bytes(0, clear);
            }
            addr_of_mut!((*h).magic).write_unaligned(0xDEAD_BEEF);
        })
    });
    if copied.is_none() {
        // Roll back the newly allocated slot.
        if let Some(dst_seg) = heap.segments.iter_mut().find(|s| s.id == new_meta.seg_id) {
            dst_seg.insert_free(new_meta.offset, new_meta.slot_len);
            dst_seg.live_count = dst_seg.live_count.saturating_sub(1);
        }
        if let Some(res) = segment::take_releasable_overflow(&mut heap.segments, new_meta.seg_id, heap.code_heap) {
            let _ = crate::kernel32::memory::release_guest_owned(res);
        }
        return Err(STATUS_ACCESS_VIOLATION);
    }

    let overflow = if let Some(old_seg) = heap.segments.iter_mut().find(|s| s.id == old_meta.seg_id) {
        old_seg.insert_free(old_meta.offset, old_meta.slot_len);
        old_seg.live_count = old_seg.live_count.saturating_sub(1);
        segment::take_releasable_overflow(&mut heap.segments, old_meta.seg_id, heap.code_heap)
    } else {
        None
    };

    heap.blocks.remove(&(p as usize));
    heap.blocks.insert(np_addr, Some(new_meta));
    segment::unregister_private_block(p as usize);
    segment::register_private_block(np_addr, handle as usize as u32, new_meta);
    heap.used = used;
    crate::ntdll::rtl_heap_ext::on_heap_realloc(handle, p, np, old, new_size, flags);
    Ok((np, overflow))
}

unsafe fn realloc_block(
    h: *mut Header,
    heap: Option<&mut PrivateHeap>,
    p: *mut c_void,
    new_size: usize,
    flags: u32,
) -> Result<*mut c_void, NTSTATUS> {
    let flags = flags | heap.as_ref().map_or(0, |h| h.flags);
    let old = addr_of!((*h).size).read_unaligned();
    let old_total = block_bytes(h);
    let info = flags & HEAP_ADD_USER_INFO != 0;
    let total = bytes(new_size, info).ok_or(STATUS_NO_MEMORY)?;
    let used = heap
        .as_ref()
        .map(|h| resized_usage(h, old_total, total))
        .transpose()?;
    let old_info = addr_of!((*h).user_info).read_unaligned() != 0;
    let in_place = flags & HEAP_REALLOC_IN_PLACE_ONLY != 0;
    let np = if in_place {
        // We can only shrink (or keep) in place safely.
        if new_size > old || total > old_total {
            return Err(STATUS_NO_MEMORY);
        }
        retire_host_watches(h);
        p
    } else if crate::shadow::heap_on() {
        let id = addr_of!((*h).heap).read_unaligned();
        let np = alloc_block(id, new_size, flags, total);
        if np.is_null() {
            return Err(STATUS_NO_MEMORY);
        }
        std::ptr::copy_nonoverlapping(p.cast::<u8>(), np.cast::<u8>(), old.min(new_size));
        release(h);
        np
    } else {
        // Invalidate before handing the allocation to the host allocator.
        // A failed reallocation conservatively cancels any pending copyout.
        retire_host_watches(h);
        let base = libc::realloc(h.cast(), total).cast::<u8>();
        if base.is_null() {
            return Err(STATUS_NO_MEMORY);
        }
        base.add(HDR).cast()
    };
    let nh = np.cast::<u8>().sub(HDR).cast::<Header>();
    addr_of_mut!((*nh).size).write_unaligned(new_size);
    addr_of_mut!((*nh).user_info).write_unaligned(info as u8);
    addr_of_mut!((*nh).user_flags).write_unaligned(((flags & HEAP_USER_FLAGS) >> 8) as u8);
    if new_size > old {
        let exposed = new_size - old;
        let clear = if flags & HEAP_ZERO_MEMORY != 0 {
            exposed
        } else if old_info {
            exposed.min(INFO_BYTES)
        } else {
            0
        };
        np.cast::<u8>().add(old).write_bytes(0, clear);
    }
    if info {
        np.cast::<u8>().add(new_size).write_bytes(0, INFO_BYTES);
    }
    if heap.is_none() && !crate::shadow::heap_on() {
        PROCESS_PAYLOAD.fetch_add(new_size.wrapping_sub(old), Ordering::Relaxed);
        if old_info != info {
            let delta = (total - new_size).wrapping_sub(old_total - old);
            PROCESS_OVERHEAD.fetch_add(delta, Ordering::Relaxed);
        }
    }
    if let (Some(heap), Some(used)) = (heap, used) {
        if np != p {
            heap.blocks.remove(&(p as usize));
            heap.blocks.insert(np as usize, None);
        }
        heap.used = used;
        crate::ntdll::rtl_heap_ext::on_heap_realloc(owner(nh), p, np, old, new_size, flags);
    }
    Ok(np)
}

// ---- _aligned_malloc family (MSVC layout: original pointer stored just
// below the aligned block, so `_aligned_free` only needs the user pointer).

pub unsafe fn aligned_alloc(size: usize, align: usize, offset: usize) -> *mut c_void {
    if !align.is_power_of_two() || (offset != 0 && offset >= size) {
        return std::ptr::null_mut();
    }
    let align = align.max(std::mem::size_of::<usize>());
    const META: usize = std::mem::size_of::<usize>() * 2;
    let Some(total) = size.checked_add(META).and_then(|v| v.checked_add(align - 1)) else {
        return std::ptr::null_mut();
    };
    let raw = alloc(total, false);
    if raw.is_null() {
        return std::ptr::null_mut();
    }
    // The caller aligns p + offset, so an odd offset also makes both
    // metadata words unaligned. Compute only the low bits of the padding.
    let start = raw.cast::<u8>().add(META);
    let pad = (start as usize).wrapping_add(offset).wrapping_neg() & (align - 1);
    let aligned = start.add(pad);
    aligned.cast::<*mut c_void>().sub(1).write_unaligned(raw);
    aligned.cast::<usize>().sub(2).write_unaligned(size);
    aligned.cast()
}

pub unsafe fn aligned_free(p: *mut c_void) {
    if !p.is_null() {
        free(p.cast::<*mut c_void>().sub(1).read_unaligned());
    }
}

pub unsafe fn aligned_size(p: *mut c_void) -> usize {
    p.cast::<usize>().sub(2).read_unaligned()
}

pub unsafe fn aligned_realloc(p: *mut c_void, size: usize, align: usize, offset: usize) -> *mut c_void {
    if p.is_null() {
        return aligned_alloc(size, align, offset);
    }
    if size == 0 {
        aligned_free(p);
        return std::ptr::null_mut();
    }
    let n = aligned_alloc(size, align, offset);
    if n.is_null() {
        return n;
    }
    let old = aligned_size(p);
    std::ptr::copy_nonoverlapping(p as *const u8, n as *mut u8, old.min(size));
    aligned_free(p);
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    impl ResultOwner {
        pub(crate) fn owns(self, addr: usize) -> bool {
            crate::thread::defer_lock(&RESULTS).get(&addr).is_some_and(|r| r.owner == self)
        }
    }

    #[test]
    fn paired_outputs_reject_reused_vm_even_when_both_addresses_are_writable() {
        use crate::kernel32::memory::{
            inaccessible, VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        fn writable(addr: usize, len: usize) -> bool {
            inaccessible(addr, len, true).is_none()
        }
        unsafe {
            let mut slot = 0usize;
            let out = OutputSpan::capture(&raw mut slot as usize, size_of::<usize>(), writable).unwrap();
            let flags = MEM_RESERVE | MEM_COMMIT;
            let base = VirtualAlloc(std::ptr::null_mut(), 0x10000, flags, PAGE_READWRITE);
            assert!(!base.is_null());
            let p = base.cast::<u8>().add(5);
            let data = OutputSpan::capture(p as usize, 4, writable).unwrap();
            assert!(out.publish(Some(&data), || slot = p as usize));
            assert_eq!(slot, p as usize);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
            assert_eq!(VirtualAlloc(base, 0x10000, flags, PAGE_READWRITE), base);
            assert!(writable(p as usize, 4));
            assert!(!out.publish(Some(&data), || slot = 0));
            assert_eq!(slot, p as usize);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn callback_outputs_follow_interior_ranges_on_realloc_and_view_drop() {
        unsafe {
            let view = ProcessView::new(32).unwrap();
            let first = OutputWatch::new(view.as_ptr() as usize + 7, 4).unwrap();
            let block = alloc(8192, true);
            assert!(!block.is_null());
            let second = OutputWatch::new(block as usize + 6001, 8).unwrap();
            assert_eq!(first.with_pair(&second, || 42), Some(42));
            let shrunk = realloc(block, 16, false, true);
            assert_eq!(shrunk, block);
            assert_eq!(first.with_pair(&second, || 42), None);
            let third = OutputWatch::new(shrunk as usize + 1, 4).unwrap();
            assert!(first.with_pair(&third, || ()).is_some());
            drop(view);
            assert!(first.with_pair(&third, || ()).is_none());
            assert!(free(shrunk));
        }
    }

    #[test]
    fn process_view_rejects_guest_retirement_even_after_header_changes() {
        let view = ProcessView::wide(&[65, 66]).unwrap();
        let address = view.as_ptr() as usize;
        unsafe {
            assert_eq!(size_in(process_heap(), 0, view.as_ptr()), Some(6));
            assert_eq!(view.as_ptr().cast::<u16>().add(2).read_unaligned(), 0);
            std::thread::spawn(move || {
                let ptr = address as *mut c_void;
                assert!(!free_in(process_heap(), 0, ptr));
                assert!(realloc(ptr, 64, false, false).is_null());
            }).join().unwrap();
            let h = (address - HDR) as *mut Header;
            addr_of_mut!((*h).size).write_unaligned(1);
            assert!(!free(view.as_ptr()));
            assert!(realloc_with_flags(process_heap(), view.as_ptr(), 8, 0).is_err());
            assert_eq!(view.as_ptr().cast::<u16>().read_unaligned(), 65);
        }
        drop(view);
        assert!(!VIEWS.lock().unwrap().contains_key(&address));
    }

    #[test]
    fn heap_probes_reject_interior_pointers_even_with_forged_metadata() {
        unsafe {
            let original = alloc(64, true);
            assert!(!original.is_null());
            original.cast::<Header>().write_unaligned(Header {
                size: 8,
                magic: MAGIC,
                heap: 0,
                user_info: 0,
                user_flags: 0,
            });
            for bad in [original.cast::<u8>().add(1).cast(), original.cast::<u8>().add(HDR).cast(),
                        1usize as *mut c_void, usize::MAX as *mut c_void] {
                assert!(!is_ours(bad));
                assert_eq!(size(bad), None);
                assert!(header(bad).is_none());
            }
            assert_eq!(size(original), Some(64));
            assert!(free(original));
        }
    }

    #[test]
    fn enumeration_pins_only_the_current_heap_and_permits_reentry() {
        unsafe {
            let active = create_heap();
            let removed = create_heap();
            let mut added = null_mut();
            let mut seen = Vec::new();
            let result = enumerate_heaps(|handle| {
                seen.push(handle);
                if handle == process_heap() {
                    assert!(destroy_heap(removed));
                    added = create_heap();
                    assert!(!added.is_null());
                }
                if handle == active {
                    assert!(!destroy_heap(active));
                    let block = alloc_in(active, 27, false);
                    assert!(!block.is_null() && free_in(active, 0, block));
                    let mut nested = Vec::new();
                    assert_eq!(
                        enumerate_heaps(|inner| {
                            nested.push(inner);
                            0
                        }),
                        0
                    );
                    assert!(nested.contains(&added) && nested.contains(&active));
                    assert!(!destroy_heap(active));
                }
                0
            });
            assert_eq!(result, 0);
            assert_eq!(seen.first(), Some(&process_heap()));
            assert!(seen.contains(&active));
            assert!(!seen.contains(&removed) && !seen.contains(&added));
            assert!(destroy_heap(active) && destroy_heap(added));
        }
    }

    #[test]
    fn private_heap_rejects_corrupt_owner_extent_and_user_tail() {
        unsafe {
            let h = create_heap();
            let p = alloc_with_flags(h, 17, HEAP_ADD_USER_INFO).unwrap();
            let header = header(p).unwrap().ptr;
            let size_field = addr_of_mut!((*header).size);
            let owner_field = addr_of_mut!((*header).heap);
            let info_field = addr_of_mut!((*header).user_info);
            let original_owner = owner_field.read_unaligned();
            let capacity = segment::lookup_private_block(p as usize).unwrap().1.slot_len - HDR;

            // A plausible payload is still invalid if it leaves no room
            // for the tagged tail. Do not write the slot or remove the block.
            size_field.write_unaligned(capacity);
            assert_eq!(size_in(h, 0, p), None);
            assert!(user_info(h, 0, p, Some(p), None).is_err());
            assert_eq!(summary(h), Err(STATUS_UNSUCCESSFUL));
            assert!(!free_in(h, 0, p));
            size_field.write_unaligned(17);
            owner_field.write_unaligned(0);
            assert!(!is_ours(p));
            assert!(!free(p));
            assert_eq!(size_in(h, 0, p), None);
            assert_eq!(walk_checked(h, std::ptr::null()), Err(STATUS_UNSUCCESSFUL));
            owner_field.write_unaligned(original_owner);
            info_field.write_unaligned(2);
            assert_eq!(size_in(h, 0, p), None);
            info_field.write_unaligned(1);
            assert_eq!(user_info(h, 0, p, None, None), Ok((Some(null_mut()), 0)));
            assert_eq!(summary(h).unwrap().0, 17);
            assert!(free_in(h, 0, p));
            assert!(destroy_heap(h));
        }
    }

    #[test]
    fn roundtrip() {
        unsafe {
            let p = alloc(100, true);
            assert_eq!(size(p), Some(100));
            assert_eq!(p as usize % 16, 0);
            let p = realloc(p, 1000, true, false);
            assert_eq!(*(p as *mut u8).add(999), 0);
            assert!(free(p));
            let a = aligned_alloc(77, 256, 0);
            assert_eq!(a as usize % 256, 0);
            assert_eq!(aligned_size(a), 77);
            let a = aligned_realloc(a, 300, 256, 0);
            assert_eq!(a as usize % 256, 0);
            aligned_free(a);
        }
    }
}
