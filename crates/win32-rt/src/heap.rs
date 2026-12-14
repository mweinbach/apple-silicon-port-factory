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
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_NO_MORE_ENTRIES, STATUS_UNSUCCESSFUL,
};
use crate::types::NTSTATUS;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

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
static PROCESS_PAYLOAD: AtomicUsize = AtomicUsize::new(0);
static PROCESS_OVERHEAD: AtomicUsize = AtomicUsize::new(0);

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
    // A weak snapshot identifies this heap across handle reuse. Only an
    // active enumeration callback holds an additional strong reference.
    identity: Arc<()>,
    blocks: BTreeSet<usize>,
    flags: u32,
    owner: Option<(std::thread::ThreadId, u32)>,
    limit: usize,
    used: usize,
}

/// Only custom heaps are indexed. The normal process heap allocation
/// path stays lock-free, including in the forked shadow runtime.
fn custom_heaps() -> &'static Mutex<BTreeMap<u32, PrivateHeap>> {
    static M: OnceLock<Mutex<BTreeMap<u32, PrivateHeap>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn heap_id(handle: *mut c_void) -> Option<u32> {
    let id = u32::try_from(handle as usize).ok()?;
    (id >= PROCESS_HEAP_ID && id & 0xffff == 0).then_some(id)
}

pub fn create_heap() -> *mut c_void {
    create_with_options(0, usize::MAX)
}

pub(crate) fn create_with_options(flags: u32, limit: usize) -> *mut c_void {
    let mut heaps = crate::thread::defer_lock(custom_heaps());
    // Never overwrite a live allocation set on 32-bit ID wrap.
    for _ in 0..=u16::MAX {
        let id = NEXT_HEAP.fetch_add(0x1_0000, Ordering::Relaxed) as u32;
        if id <= PROCESS_HEAP_ID || heaps.contains_key(&id) {
            continue;
        }
        heaps.insert(
            id,
            PrivateHeap {
                identity: Arc::new(()),
                blocks: BTreeSet::new(),
                flags,
                owner: None,
                limit,
                used: 0,
            },
        );
        return id as usize as *mut c_void;
    }
    null_mut()
}

pub fn all_heaps() -> Vec<*mut c_void> {
    let mut v = vec![process_heap()];
    for &id in crate::thread::defer_lock(custom_heaps()).keys() {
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
        let heaps = crate::thread::defer_lock(custom_heaps());
        if snapshot.try_reserve_exact(heaps.len()).is_err() {
            return STATUS_NO_MEMORY;
        }
        for (&id, heap) in heaps.iter() {
            snapshot.push((id, Arc::downgrade(&heap.identity)));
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
            let heaps = crate::thread::defer_lock(custom_heaps());
            let Some(heap) = heaps.get(&id) else { continue };
            if original.as_ptr() != Arc::as_ptr(&heap.identity) {
                continue;
            }
            Arc::clone(&heap.identity)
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
    let map = crate::thread::defer_lock(custom_heaps());
    let heap = map.get(&heap_id(handle)?)?;
    Some((heap.flags, 0))
}

// Explicit process locks gate the public Heap* and Rtl*Heap calls. Keep
// raw CRT allocation and allocator-internal operations out of this lock:
// they run while holding unrelated runtime locks. When no process lock is
// requested, the public process heap fast path needs just an atomic read.
static PROCESS_GATE: crate::sync::ReentrantLock = crate::sync::ReentrantLock::new();
static PROCESS_LOCKS: AtomicUsize = AtomicUsize::new(0);
static HEAP_RELEASED: Condvar = Condvar::new();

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
    with_heap(handle, HEAP_NO_SERIALIZE, |heap| {
        let heap = heap.ok_or(STATUS_INVALID_HANDLE)?;
        if heap.flags & HEAP_NO_SERIALIZE != 0 {
            return Ok(());
        }
        let Some((thread, depth)) = heap.owner else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if thread != std::thread::current().id() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if depth == 1 {
            heap.owner = None;
            HEAP_RELEASED.notify_all();
        } else {
            heap.owner = Some((thread, depth - 1));
        }
        Ok(())
    })
    .is_ok()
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
// call guest code or acquire the guest VM-map lock from inside the action.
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
    let mut map = custom_heaps().lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let heap = map.get_mut(&id).ok_or(STATUS_INVALID_HANDLE)?;
        if flags & HEAP_NO_SERIALIZE != 0
            || heap
                .owner
                .is_none_or(|(owner, _)| owner == std::thread::current().id())
        {
            return action(Some(heap));
        }
        map = HEAP_RELEASED.wait(map).unwrap_or_else(|e| e.into_inner());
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
        let flags = flags | heap.as_ref().map_or(0, |h| h.flags);
        let total = bytes(size, flags & HEAP_ADD_USER_INFO != 0).ok_or(STATUS_NO_MEMORY)?;
        let used = heap.as_ref().map(|h| resized_usage(h, 0, total)).transpose()?;
        let id = if heap.is_some() {
            (handle as usize >> 16) as u16
        } else {
            0
        };
        let p = alloc_block(id, size, flags, total);
        if p.is_null() {
            return Err(STATUS_NO_MEMORY);
        }
        if let (Some(heap), Some(used)) = (heap, used) {
            heap.blocks.insert(p as usize);
            heap.used = used;
            crate::ntdll::rtl_heap_ext::on_heap_alloc(handle, p, size, flags);
        }
        Ok(p)
    })
}

pub unsafe fn destroy_heap(heap_handle: *mut c_void) -> bool {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(id) = heap_id(heap_handle).filter(|&id| id != PROCESS_HEAP_ID) else {
        return false;
    };
    let heap = {
        let mut heaps = crate::thread::defer_lock(custom_heaps());
        let Some(heap) = heaps.get(&id) else {
            return false;
        };
        if heap.owner.is_some() || Arc::strong_count(&heap.identity) != 1 {
            return false;
        }
        let removed = heaps.remove(&id).unwrap();
        crate::ntdll::rtl_heap_ext::on_heap_destroy(heap_handle);
        removed
    };
    for ptr in heap.blocks {
        let p = ptr as *mut c_void;
        if let Some(h) = header(p).filter(|&h| owner(h) == heap_handle) {
            release(h);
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
            heap.blocks.first()
        } else {
            let addr = previous as usize;
            if !heap.blocks.contains(&addr) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            heap.blocks
                .range((std::ops::Bound::Excluded(addr), std::ops::Bound::Unbounded))
                .next()
        };
        let ptr = *next.ok_or(STATUS_NO_MORE_ENTRIES)? as *mut c_void;
        let h = checked_header(ptr, true)
            .filter(|&h| owner(h) == handle)
            .ok_or(STATUS_UNSUCCESSFUL)?;
        let size = addr_of!((*h).size).read_unaligned();
        Ok((ptr, size, (block_bytes(h) - size) as u8))
    })
}

/// Sum only actual host allocations. The process heap does not maintain
/// an index, and a shadow arena cannot report individual malloc extents.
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
        for &addr in &heap.blocks {
            let h = checked_header(addr as *mut c_void, true)
                .filter(|&h| owner(h) == handle)
                .ok_or(STATUS_UNSUCCESSFUL)?;
            let size = addr_of!((*h).size).read_unaligned();
            allocated = allocated.checked_add(size).ok_or(STATUS_UNSUCCESSFUL)?;
            committed = committed
                .checked_add(libc::malloc_size(h.cast()))
                .ok_or(STATUS_UNSUCCESSFUL)?;
            used = used.checked_add(block_bytes(h)).ok_or(STATUS_UNSUCCESSFUL)?;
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

/// Guest callers pass arbitrary addresses to HeapSize, HeapValidate,
/// GlobalHandle and resource decoders. A plausible magic value inside
/// another object does not make an interior pointer an allocation.
unsafe fn checked_header(p: *mut c_void, probe: bool) -> Option<*mut Header> {
    let addr = p as usize;
    let base = addr.checked_sub(HDR)?;
    if base == 0 || base & 15 != 0 {
        return None;
    }
    let shadow = crate::shadow::heap_on();
    let capacity = if shadow {
        // Forked shadow runs can hold both arena and inherited process
        // blocks. Never enter the host allocator or acquire a lock there.
        usize::MAX - addr
    } else {
        // Darwin reports the allocation extent (including any padding)
        // only for a block start. No global lock on the process heap.
        libc::malloc_size(base as *const c_void).checked_sub(HDR)?
    };
    // A guest probe can target a protected page. Check the actual host
    // mapping without taking the guest VM lock or accessing a TEB.
    if (shadow || probe) && crate::kernel32::memory::accessible_host_end(base, !probe)? < addr {
        return None;
    }
    let h = base as *mut Header;
    if addr_of!((*h).magic).read_unaligned() != MAGIC {
        return None;
    }
    let info = addr_of!((*h).user_info).read_unaligned();
    let size = addr_of!((*h).size).read_unaligned();
    if info > 1 || addr_of!((*h).heap).read_unaligned() == 1 || bytes(size, info != 0)? - HDR > capacity {
        return None;
    }
    if shadow && info != 0 {
        let tail = addr.checked_add(size)?;
        if crate::kernel32::memory::accessible_host_end(tail, !probe)? < tail.checked_add(INFO_BYTES)? {
            return None;
        }
    }
    Some(h)
}

unsafe fn header(p: *mut c_void) -> Option<*mut Header> {
    checked_header(p, false)
}

pub unsafe fn is_ours(p: *mut c_void) -> bool {
    checked_header(p, true).is_some()
}

unsafe fn with_block<T>(
    handle: *mut c_void,
    flags: u32,
    p: *mut c_void,
    probe: bool,
    action: impl FnOnce(*mut Header, Option<&mut PrivateHeap>) -> Result<T, NTSTATUS>,
) -> Result<T, NTSTATUS> {
    with_heap(handle, flags, |heap| {
        if heap.as_ref().is_some_and(|h| !h.blocks.contains(&(p as usize))) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let h = checked_header(p, probe)
            .filter(|&h| owner(h) == handle)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        action(h, heap)
    })
}

unsafe fn release(h: *mut Header) {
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
    p.is_null()
        || with_block(handle, flags, p, false, |h, heap| {
            if let Some(heap) = heap {
                heap.used = heap.used.checked_sub(block_bytes(h)).ok_or(STATUS_UNSUCCESSFUL)?;
                heap.blocks.remove(&(p as usize));
                crate::ntdll::rtl_heap_ext::on_heap_free(handle, p);
            }
            release(h);
            Ok(())
        })
        .is_ok()
}

pub unsafe fn free(p: *mut c_void) -> bool {
    if p.is_null() {
        return true;
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(h) = header(p) else {
        log::error!("heap free of foreign/corrupt pointer {p:p} (caller should crash on Windows too); leaking");
        return false;
    };
    let handle = owner(h);
    if handle == process_heap() {
        release(h);
        true
    } else {
        free_in(handle, 0, p)
    }
}

pub unsafe fn size(p: *mut c_void) -> Option<usize> {
    checked_header(p, true).map(|h| addr_of!((*h).size).read_unaligned())
}

pub(crate) unsafe fn size_in(handle: *mut c_void, flags: u32, p: *const c_void) -> Option<usize> {
    with_block(handle, flags, p.cast_mut(), true, |h, _| {
        Ok(addr_of!((*h).size).read_unaligned())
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
    with_block(handle, flags, p, true, |h, heap| {
        let _guard =
            (heap.is_none() && !crate::shadow::heap_on()).then(|| crate::thread::defer_lock(&PROCESS_INFO));
        let bits = addr_of_mut!((*h).user_flags);
        let old = ((bits.read_unaligned() as u32) << 8) & HEAP_USER_FLAGS;
        if addr_of!((*h).user_info).read_unaligned() == 0 {
            return if write {
                Err(STATUS_INVALID_PARAMETER)
            } else {
                Ok((None, old))
            };
        }
        let size = addr_of!((*h).size).read_unaligned();
        let slot = user_slot(p, size);
        // Do not acquire the guest VM lock under a heap lock. The validated
        // header bounds the slot, but the guest can separately protect it.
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
    })
}

pub unsafe fn realloc(p: *mut c_void, new_size: usize, zero: bool, in_place_only: bool) -> *mut c_void {
    if p.is_null() {
        return alloc(new_size, zero);
    }
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let Some(h) = header(p) else {
        log::error!("heap realloc of foreign pointer {p:p}");
        return null_mut();
    };
    let mut flags = if zero { HEAP_ZERO_MEMORY } else { 0 };
    if in_place_only {
        flags |= HEAP_REALLOC_IN_PLACE_ONLY;
    }
    let handle = owner(h);
    if handle == process_heap() {
        // Keep the raw CRT path lock-free and avoid probing malloc_size twice.
        realloc_block(h, None, p, new_size, flags).unwrap_or(null_mut())
    } else {
        realloc_with_flags(handle, p, new_size, flags).unwrap_or(null_mut())
    }
}

pub(crate) unsafe fn realloc_with_flags(
    handle: *mut c_void,
    p: *mut c_void,
    new_size: usize,
    flags: u32,
) -> Result<*mut c_void, NTSTATUS> {
    with_block(handle, flags, p, false, |h, heap| {
        realloc_block(h, heap, p, new_size, flags)
    })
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
            heap.blocks.insert(np as usize);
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
            let header = header(p).unwrap();
            let size_field = addr_of_mut!((*header).size);
            let owner_field = addr_of_mut!((*header).heap);
            let info_field = addr_of_mut!((*header).user_info);
            let original_owner = owner_field.read_unaligned();
            let capacity = libc::malloc_size(header.cast()) - HDR;

            // A plausible payload is still invalid if it leaves no room
            // for the tagged tail. Do not write the slot or remove the block.
            size_field.write_unaligned(capacity);
            assert_eq!(size_in(h, 0, p), None);
            assert!(user_info(h, 0, p, Some(p), None).is_err());
            assert_eq!(summary(h), Err(STATUS_UNSUCCESSFUL));
            assert!(!free_in(h, 0, p));
            size_field.write_unaligned(17);
            owner_field.write_unaligned(0);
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
