//! Virtual memory (VirtualAlloc & co.), heaps (HeapAlloc & co.), Local/Global.
//!
//! VirtualAlloc reservations are tracked with per-range state so that
//! VirtualQuery/VirtualFree behave like Windows (64K allocation granularity,
//! decommitted pages read as zero on recommit).

use crate::heap;
use crate::types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::sync::Mutex;

mod controls;
pub(crate) use controls::guest_file_cache_limits;
// @exports GetSystemFileCacheSize SetSystemFileCacheSize AllocateUserPhysicalPages
// @exports AllocateUserPhysicalPagesNuma FreeUserPhysicalPages MapUserPhysicalPages
pub use controls::{
    GetSystemFileCacheSize, SetSystemFileCacheSize, AllocateUserPhysicalPages,
    AllocateUserPhysicalPagesNuma, FreeUserPhysicalPages, MapUserPhysicalPages,
};

mod working_set;
pub(super) use working_set::trim_guest_private_pages;

mod batch_view;
pub(crate) use batch_view::ReadOnlyBatchView;

pub unsafe extern "win64" fn AddSecureMemoryCacheCallback(callback: usize) -> BOOL {
    let status = crate::ntdll::RtlRegisterSecureMemoryCacheCallback(callback);
    if status != 0 {
        crate::teb::set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn RemoveSecureMemoryCacheCallback(callback: usize) -> BOOL {
    if crate::ntdll::RtlDeregisterSecureMemoryCacheCallback(callback) == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_REPLACE_PLACEHOLDER: u32 = 0x4000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
pub const MEM_FREE: u32 = 0x10000;
pub const MEM_PRIVATE: u32 = 0x20000;
pub const MEM_MAPPED: u32 = 0x40000;
pub const MEM_RESERVE_PLACEHOLDER: u32 = 0x40000;
pub const MEM_RESET: u32 = 0x80000;
pub const MEM_TOP_DOWN: u32 = 0x100000;
pub const MEM_WRITE_WATCH: u32 = 0x200000;
pub const MEM_RESET_UNDO: u32 = 0x1000000;
pub const MEM_LARGE_PAGES: u32 = 0x20000000;
pub const MEM_IMAGE: u32 = 0x1000000;
pub const MEM_PRESERVE_PLACEHOLDER: u32 = 0x2;
pub const MEM_COALESCE_PLACEHOLDERS: u32 = 0x1;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD: u32 = 0x100;
pub const WRITE_WATCH_FLAG_RESET: u32 = 0x01;
const LARGE_PAGE_SIZE: usize = 2 * 1024 * 1024;

const PAGE: usize = 0x1000;
#[cfg(target_arch = "x86_64")]
const HOST_PAGE: usize = 0x1000;
#[cfg(not(target_arch = "x86_64"))]
const HOST_PAGE: usize = 0x4000;
const GRANULARITY: usize = 0x10000;
const MAX_USER: usize = 0x7fff_fffe_ffff; // GetSystemInfo's upper application address.

// Darwin <sys/mman.h> reports one byte of residency information per host page.
const MINCORE_INCORE: u8 = 0x01;
const MINCORE_PAGED_OUT: u8 = 0x20;
const MINCORE_COPIED: u8 = 0x40;
const MINCORE_ANONYMOUS: u8 = 0x80;

/// Notified with `[start, end)` whenever guest memory is committed, protected or freed while
/// executable (before or after the change). The x86-64 interpreter caches decoded code and uses
/// this to revalidate run-time generated code (V8 rewrites its code pages between toggling them
/// RWX and RX), see `aw2_game::emu::note_code_region`.
static CODE_REGION_HOOK: std::sync::OnceLock<fn(usize, usize)> = std::sync::OnceLock::new();

pub fn set_code_region_hook(f: fn(usize, usize)) {
    let _ = CODE_REGION_HOOK.set(f);
}

#[inline]
fn is_exec(prot: u32) -> bool {
    prot & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0
}

fn note_code_region(start: usize, end: usize) {
    if let Some(f) = CODE_REGION_HOOK.get() {
        f(start, end);
    }
}

unsafe fn host_mprotect(addr: usize, len: usize, prot: i32) -> i32 {
    let start = addr & !(HOST_PAGE - 1);
    let end = (addr + len + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    if (prot & libc::PROT_WRITE) == 0 {
        HAS_IO_RESTRICTED_PAGES.store(true, std::sync::atomic::Ordering::Release);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let prot = if prot & libc::PROT_WRITE != 0 {
        prot & !libc::PROT_EXEC
    } else {
        prot
    };
    libc::mprotect(start as *mut c_void, end - start, prot)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemAddressRequirements {
    pub lowest_starting_address: usize,
    pub highest_ending_address: usize,
    pub alignment: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemExtendedParameter {
    pub ty_flags: u64,
    pub value: u64,
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, get_extended_params and
// NtAllocateVirtualMemoryEx. Copyright 1997, 2002, 2020 Alexandre Julliard.
// LGPL-2.1-or-later. All descriptors have fixed Win64 layouts.
pub(super) unsafe fn parse_extended_requirements(
    ext: *const c_void,
    count: u32,
) -> Result<MemAddressRequirements, NtVmError> {
    const DESCRIPTOR_SIZE: usize = std::mem::size_of::<MemExtendedParameter>();
    const REQUIREMENTS_SIZE: usize = std::mem::size_of::<MemAddressRequirements>();
    let mut requirements = MemAddressRequirements::default();
    if count == 0 {
        return Ok(requirements);
    }
    if ext.is_null() || count > 6 {
        return Err(NtVmError::InvalidParameter);
    }
    let mut buf = [0; 6 * DESCRIPTOR_SIZE];
    let descriptors = &mut buf[..count as usize * DESCRIPTOR_SIZE];
    if !guest_io_accessible(ext as usize, descriptors.len(), false)
        || read_guest_io_bytes(ext.cast(), descriptors).is_err()
    {
        return Err(NtVmError::AccessViolation);
    }

    let mut seen = 0u32;
    for bytes in descriptors.chunks_exact(DESCRIPTOR_SIZE) {
        let parameter = bytes.as_ptr().cast::<MemExtendedParameter>().read_unaligned();
        let ty = (parameter.ty_flags & 0xff) as u32;
        if !(1..=6).contains(&ty) || seen & (1 << ty) != 0 {
            return Err(NtVmError::InvalidParameter);
        }
        seen |= 1 << ty;
        match ty {
            1 => {
                let address = parameter.value as usize;
                if address == 0 {
                    return Err(NtVmError::InvalidParameter);
                }
                let mut bytes = [0; REQUIREMENTS_SIZE];
                if !guest_io_accessible(address, bytes.len(), false)
                    || read_guest_io_bytes(address as *const u8, &mut bytes).is_err()
                {
                    return Err(NtVmError::AccessViolation);
                }
                requirements = bytes.as_ptr().cast::<MemAddressRequirements>().read_unaligned();
                let low = requirements.lowest_starting_address;
                let high = requirements.highest_ending_address;
                let align = requirements.alignment;
                // Wine's tests/virtual.c accepts a page-end upper bound.
                // The lower bound is always allocation-granularity aligned.
                if (align != 0 && (!align.is_power_of_two() || align < GRANULARITY))
                    || low > MAX_USER
                    || low % GRANULARITY != 0
                    || high > MAX_USER
                    || (high != 0 && (high <= low || (high + 1) % PAGE != 0))
                {
                    return Err(NtVmError::InvalidParameter);
                }
            }
            // A preferred NUMA node permits fallback to the sole guest
            // node. Zero attribute flags add no allocation requirements.
            2 => {}
            5 if parameter.value as u32 == 0 => {}
            // No memory partition, physical-page handle, special attribute
            // or guest image-machine allocation backend is available.
            _ => return Err(NtVmError::InvalidParameter),
        }
    }
    Ok(requirements)
}

pub unsafe fn parse_extended_alignment(ext: *const c_void, count: u32) -> Result<usize, u32> {
    parse_extended_requirements(ext, count)
        .map(|req| req.alignment.max(GRANULARITY))
        .map_err(NtVmError::to_win32)
}

#[inline]
fn is_writable_prot(prot: u32) -> bool {
    matches!(
        prot & 0xFF,
        PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
    )
}

#[inline]
fn is_writecopy_prot(prot: u32) -> bool {
    matches!(prot & 0xff, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY)
}

#[inline]
pub(super) fn validate_page_prot(prot: u32) -> Result<(), u32> {
    const PAGE_NOCACHE: u32 = 0x200;
    const PAGE_WRITECOMBINE: u32 = 0x400;
    const PAGE_TARGETS_INVALID: u32 = 0x4000_0000;
    const VALID_MODIFIERS: u32 = PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | PAGE_TARGETS_INVALID;
    let base = prot & 0xFF;
    let mods = prot & !0xFF;
    // Per Microsoft Learn (Memory Protection Constants):
    // - Exactly one base protection bit in 0x01..=0x80 must be set.
    // - Only documented modifier bits are permitted.
    // - PAGE_GUARD, PAGE_NOCACHE, and PAGE_WRITECOMBINE cannot combine with PAGE_NOACCESS;
    //   PAGE_NOCACHE and PAGE_WRITECOMBINE are mutually exclusive.
    if base.count_ones() != 1 || (mods & !VALID_MODIFIERS) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if (mods & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE)) != 0 && base == PAGE_NOACCESS {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if (mods & PAGE_NOCACHE) != 0 && (mods & PAGE_WRITECOMBINE) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

pub fn win_prot_to_host(p: u32) -> i32 {
    if p & PAGE_GUARD != 0 {
        return libc::PROT_NONE;
    }
    match p & 0xff {
        PAGE_NOACCESS => libc::PROT_NONE,
        PAGE_READONLY => libc::PROT_READ,
        PAGE_READWRITE | PAGE_WRITECOPY => libc::PROT_READ | libc::PROT_WRITE,
        PAGE_EXECUTE => libc::PROT_EXEC | libc::PROT_READ,
        PAGE_EXECUTE_READ => libc::PROT_READ | libc::PROT_EXEC,
        PAGE_EXECUTE_WRITECOPY | PAGE_EXECUTE_READWRITE => libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
        _ => libc::PROT_READ | libc::PROT_WRITE,
    }
}

#[derive(Clone, Copy, Debug)]
struct Seg {
    end: usize,
    state: u32, // MEM_COMMIT / MEM_RESERVE
    prot: u32,
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, map_view,
// free_pages_preserve_placeholder, coalesce_placeholders. Copyright 1997,
// 2002, 2020 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
// PAGE_NOACCESS alone cannot distinguish a placeholder from an ordinary
// reservation. Keep provenance in the same locked record as the extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placeholder {
    Ordinary,
    Free,
    Replaced,
}

#[derive(Clone, Copy, Debug)]
struct Alloc {
    size: usize,
    prot: u32,
    kind: u32, // MEM_PRIVATE / MEM_IMAGE / MEM_MAPPED
    // Only anonymous sections are eligible for MEM_RESET among views.
    // Missing path metadata alone does not establish pagefile backing.
    pagefile: bool,
    // Synthetic DLLs contain guest thunks. ARM64 executes their registered
    // implementations, never the bytes of the PE mapping itself.
    builtin_image: bool,
    write_watch: bool,
    placeholder: Placeholder,
    /// Zero until tracked. Odd IDs belong to runtime reservations and
    /// read-only batch views; even IDs identify borrowed VirtualAlloc
    /// views or PE image registrations.
    generation: u64,
}

#[derive(Default)]
struct VmState {
    allocs: BTreeMap<usize, Alloc>,
    segs: BTreeMap<usize, Seg>,
    /// Host-page-aligned addresses written inside `MEM_WRITE_WATCH` regions since last reset.
    write_watch_dirty: BTreeSet<usize>,
    /// Half-open 4 KiB guest ranges exposed to possible loss by MEM_RESET.
    reset_discardable: BTreeMap<usize, usize>,
    /// Non-overlapping guest lock intervals. Physical pins are shared by
    /// requested subpages of the same host page.
    locked: BTreeMap<usize, usize>,
}

static VM: Mutex<VmState> = Mutex::new(VmState {
    allocs: BTreeMap::new(),
    segs: BTreeMap::new(),
    write_watch_dirty: BTreeSet::new(),
    reset_discardable: BTreeMap::new(),
    locked: BTreeMap::new(),
});

#[inline]
fn vm_lock() -> crate::thread::DeferLockGuard<std::sync::MutexGuard<'static, VmState>> {
    crate::thread::defer_lock(&VM)
}
/// Set once any committed page in `VM` is marked `PAGE_NOACCESS` or `PAGE_GUARD`
/// (e.g. packed executables using demand-decryption). Lets speculative JIT code
/// readers avoid taking `VM.lock()` on normal games and multi-threaded `.aot` prewarm.
static HAS_NOACCESS_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once any `MEM_WRITE_WATCH` allocation is created so write-fault handlers can
/// skip taking `VM.lock()` when write-watch is unused.
static HAS_WRITE_WATCH_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once any VM host page has host `PROT_WRITE` stripped while containing a
/// logically writable 4 KiB subpage (clean `MEM_WRITE_WATCH` or mixed subpage
/// protections on 16 KiB host pages), so kernel I/O paths know to check whether
/// destination staging is needed to avoid `EFAULT`.
static HAS_IO_RESTRICTED_PAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set once `VirtualProtect` (or the fault-handler fallback) touches a host page not
/// owned by `VM` (e.g. a Darwin `malloc` page), so `heap.rs` can skip `mach_vm_region_recurse`
/// when `malloc_size` already proves a live host allocation.
static HAS_PROTECTED_HOST_MALLOC_PAGES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Set once any `MEM_IMAGE` range is marked non-committed, `PAGE_NOACCESS`, `PAGE_GUARD`,
/// or removed, disabling the lock-free `IMAGE_RANGES` fast path in `is_speculative_read_safe`.
static HAS_NOACCESS_IN_IMAGE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const MAX_IMAGE_RANGES: usize = 256;
static IMAGE_RANGES: [(std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize);
    MAX_IMAGE_RANGES] =
    [const { (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0)) };
        MAX_IMAGE_RANGES];
static IMAGE_RANGE_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[inline]
pub(crate) fn has_protected_host_malloc_pages() -> bool {
    HAS_PROTECTED_HOST_MALLOC_PAGES.load(std::sync::atomic::Ordering::Acquire)
}

impl VmState {
    fn alloc_containing(&self, addr: usize) -> Option<(usize, Alloc)> {
        let (&b, a) = self.allocs.range(..=addr).next_back()?;
        (addr < b + a.size).then_some((b, *a))
    }
    /// Keep guest execute rights in the VM registry. A synthetic PE has
    /// non-executable backing on ARM64, including when restoring an RX thunk
    /// after a guest patch or consuming a guard on a sibling subpage.
    fn host_page_protection(&self, page: usize, prot: i32) -> i32 {
        if prot & libc::PROT_EXEC != 0
            && self.alloc_containing(page).is_some_and(|(_, view)| {
                view.is_code_heap() || (cfg!(target_arch = "aarch64") && view.builtin_image)
            })
        {
            prot & !libc::PROT_EXEC
        } else {
            prot
        }
    }
    /// A partial guest tail still occupies the end of a host page. Do
    /// not rediscover that padding as a host stack or heap allocation.
    fn private_padding_end(&self, addr: usize) -> Option<usize> {
        if HOST_PAGE == PAGE {
            return None;
        }
        let (&base, view) = self.allocs.range(..=addr).next_back()?;
        let end = base.checked_add(view.size)?;
        let host_end = end.checked_next_multiple_of(HOST_PAGE)?;
        (view.kind == MEM_PRIVATE && (end..host_end).contains(&addr)).then_some(host_end)
    }
    /// Same host-page tail padding check for both private reservations and
    /// kernel-owned read-only batch views so guests cannot query or
    /// `VirtualProtect` the trailing host subpages.
    fn owned_padding_end(&self, addr: usize) -> Option<usize> {
        if HOST_PAGE == PAGE {
            return None;
        }
        let (&base, view) = self.allocs.range(..=addr).next_back()?;
        let end = base.checked_add(view.size)?;
        let host_end = end.checked_next_multiple_of(HOST_PAGE)?;
        ((view.kind == MEM_PRIVATE || view.is_readonly_batch_view())
            && (end..host_end).contains(&addr))
            .then_some(host_end)
    }
    /// Scan exact segment boundaries. An image's access flags may change
    /// before the end of a guest page. Host-owned stack and heap spans are
    /// eligible only for direct copies, never for a guest staging alias.
    fn denied_byte(&self, mut at: usize, end: usize, write: bool, guest_only: bool) -> Option<usize> {
        while at < end {
            if let Some((_, seg)) = self.segs.range(..=at).next_back().filter(|(_, s)| at < s.end) {
                if seg.state != MEM_COMMIT
                    || seg.prot & (PAGE_GUARD | PAGE_NOACCESS) != 0
                    || (write && !is_writable_prot(seg.prot))
                {
                    return Some(at);
                }
                at = end.min(seg.end);
            } else {
                if guest_only || self.alloc_containing(at).is_some() || self.owned_padding_end(at).is_some() {
                    return Some(at);
                }
                // Resume at the next recorded view, if any.
                at = self.segs.range(at + 1..end).next().map_or(end, |(&next, _)| next);
            }
        }
        None
    }
    /// Split segments so that `at` is a segment boundary.
    fn split(&mut self, at: usize) {
        if let Some((&s, seg)) = self.segs.range(..at).next_back() {
            if seg.end > at {
                let seg = *seg;
                self.segs.insert(s, Seg { end: at, ..seg });
                self.segs.insert(at, seg);
            }
        }
    }
    fn overlaps_image(&self, start: usize, end: usize) -> bool {
        if self.alloc_containing(start).is_some_and(|(_, a)| a.kind == MEM_IMAGE) {
            return true;
        }
        start < end && self.allocs.range(start..end).any(|(_, a)| a.kind == MEM_IMAGE)
    }
    fn set_range(&mut self, start: usize, end: usize, state: u32, prot: u32) {
        if state != MEM_COMMIT || (prot & 0xFF) == PAGE_NOACCESS || (prot & PAGE_GUARD) != 0 {
            if state == MEM_COMMIT {
                HAS_NOACCESS_PAGES.store(true, std::sync::atomic::Ordering::Release);
            }
            if !HAS_NOACCESS_IN_IMAGE.load(std::sync::atomic::Ordering::Relaxed)
                && self.overlaps_image(start, end)
            {
                HAS_NOACCESS_IN_IMAGE.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        self.split(start);
        self.split(end);
        let keys: Vec<usize> = self.segs.range(start..end).map(|(k, _)| *k).collect();
        for k in keys {
            self.segs.remove(&k);
        }
        self.segs.insert(start, Seg { end, state, prot });
    }
    fn remove_range(&mut self, start: usize, end: usize) {
        if start < end && !HAS_NOACCESS_IN_IMAGE.load(std::sync::atomic::Ordering::Relaxed) {
            let count = IMAGE_RANGE_COUNT.load(std::sync::atomic::Ordering::Relaxed);
            for slot in &IMAGE_RANGES[..count] {
                let lo = slot.0.load(std::sync::atomic::Ordering::Relaxed);
                let hi = slot.1.load(std::sync::atomic::Ordering::Relaxed);
                if start < hi && lo < end {
                    HAS_NOACCESS_IN_IMAGE.store(true, std::sync::atomic::Ordering::Release);
                    break;
                }
            }
        }
        self.split(start);
        self.split(end);
        let keys: Vec<usize> = self.segs.range(start..end).map(|(k, _)| *k).collect();
        for k in keys {
            self.segs.remove(&k);
        }
    }
    /// Returns `true` if any 4 KiB subpage in `[hp, hp + HOST_PAGE)` is `MEM_COMMIT`.
    fn has_committed_subpage(&self, hp: usize) -> bool {
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    return true;
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Clear write-watch / reset tracking for host pages in `[start, end)` that no longer
    /// contain any committed 4 KiB subpage (so decommitting a single 4 KiB subpage never
    /// discards tracking for surviving committed siblings in the same 16 KiB host page).
    fn clear_tracking_in(&mut self, start: usize, end: usize) {
        let hstart = start & !(HOST_PAGE - 1);
        let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
        let dirty: Vec<usize> = self
            .write_watch_dirty
            .range(hstart..hend)
            .copied()
            .filter(|&hp| !self.has_committed_subpage(hp))
            .collect();
        for hp in dirty {
            self.write_watch_dirty.remove(&hp);
        }
        self.clear_reset(start, end);
    }

    /// Half-open guest-page intervals. A large sparse reservation must
    /// not require an allocation for each 4 KiB page.
    fn insert_interval(ranges: &mut BTreeMap<usize, usize>, mut start: usize, mut end: usize) {
        if start >= end {
            return;
        }
        if let Some((&left, &right)) = ranges.range(..=start).next_back() {
            if right >= start {
                start = left;
            }
        }
        while let Some((&left, &right)) = ranges.range(start..=end).next() {
            ranges.remove(&left);
            end = end.max(right);
        }
        ranges.insert(start, end);
    }

    fn remove_interval(ranges: &mut BTreeMap<usize, usize>, start: usize, end: usize) {
        if start >= end {
            return;
        }
        while let Some((&left, &right)) = ranges.range(..end).next_back() {
            if right <= start {
                break;
            }
            ranges.remove(&left);
            if left < start {
                ranges.insert(left, start);
            }
            if right > end {
                ranges.insert(end, right);
            }
        }
    }

    fn record_reset(&mut self, start: usize, end: usize) {
        Self::insert_interval(&mut self.reset_discardable, start, end);
    }

    fn clear_reset(&mut self, start: usize, end: usize) {
        Self::remove_interval(&mut self.reset_discardable, start, end);
    }

    /// Advise only whole host pages inside one validated guest range.
    unsafe fn reset_registered_pages(&mut self, start: usize, end: usize) -> Result<bool, NtVmError> {
        const MADV_FREE_REUSABLE: i32 = 7;
        let first = start.checked_next_multiple_of(HOST_PAGE).ok_or(NtVmError::InvalidParameter)?;
        // A one-page VirtualAlloc can own just 4 KiB of its 16 KiB backing.
        // Only when the request reaches the private allocation's exact end
        // can we include its inaccessible padding. Never cover a live sibling
        // or round out a file or pagefile view, whose backing may be shared.
        let last = self.private_padding_end(end).unwrap_or(end & !(HOST_PAGE - 1));
        if first >= last {
            return Ok(false);
        }
        if self.has_lock(first, last) {
            return Err(NtVmError::AccessDenied);
        }
        // XNU's reusable-page advice also updates the process footprint.
        // Plain MADV_FREE is available on views that cannot be marked reusable.
        if libc::madvise(first as LPVOID, last - first, MADV_FREE_REUSABLE) != 0
            && libc::madvise(first as LPVOID, last - first, libc::MADV_FREE) != 0
        {
            return Err(NtVmError::InvalidParameter);
        }
        self.record_reset(first, last.min(end));
        Ok(true)
    }

    unsafe fn undo_registered_reset(&mut self, start: usize, end: usize) -> Result<(), NtVmError> {
        const MADV_FREE_REUSE: i32 = 8;
        let first = self.reset_discardable.range(..=start).next_back().map_or(start, |(&p, _)| p);
        let mut reused_end = 0;
        for (&left, &right) in self.reset_discardable.range(first..end) {
            if right <= start {
                continue;
            }
            let lo = (left.max(start) & !(HOST_PAGE - 1)).max(reused_end);
            let hi = right.min(end).checked_next_multiple_of(HOST_PAGE).ok_or(NtVmError::InvalidParameter)?;
            if lo < hi {
                // Keep the loss record if cancellation itself fails.
                if libc::madvise(lo as LPVOID, hi - lo, MADV_FREE_REUSE) != 0 {
                    return Err(NtVmError::ConflictingAddresses);
                }
                reused_end = hi;
            }
        }
        if reused_end != 0 {
            // XNU cannot prove that a reusable page was never purged and
            // zero-refaulted. Report possible loss only for the guest pages
            // requested, preserving sibling records for a later undo.
            self.clear_reset(start, end);
            return Err(NtVmError::ConflictingAddresses);
        }
        Ok(())
    }

    /// Recompute and apply host page protection for `hp` from its surviving committed
    /// 4 KiB subpages: keeps `PROT_NONE` when no subpages are committed or any sibling
    /// is `PAGE_GUARD`/`PAGE_NOACCESS`, strips `PROT_WRITE` whenever any committed
    /// subpage is non-writable (so read-only subpages still fault while valid writes to
    /// writable siblings are emulated) or when a clean `MEM_WRITE_WATCH` writable
    /// subpage needs write trapping armed.
    unsafe fn restore_host_page_prot(&self, hp: usize) -> i32 {
        if self.has_protected_subpage(hp, None) {
            return host_mprotect(hp, HOST_PAGE, libc::PROT_NONE);
        }
        let mut has_committed = false;
        let mut host_prot = 0i32;
        let mut has_non_writable = false;
        let mut arm_write_watch = false;
        let is_dirty = self.write_watch_dirty.contains(&hp);
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    has_committed = true;
                    host_prot |= win_prot_to_host(seg.prot);
                    if !is_writable_prot(seg.prot) {
                        has_non_writable = true;
                    } else if !is_dirty
                        && self.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch)
                    {
                        arm_write_watch = true;
                    }
                }
            }
            sub += PAGE;
        }
        let final_prot = if !has_committed {
            libc::PROT_NONE
        } else if has_non_writable || arm_write_watch {
            host_prot & !libc::PROT_WRITE
        } else {
            host_prot
        };
        host_mprotect(hp, HOST_PAGE, self.host_page_protection(hp, final_prot))
    }
    /// Returns `true` if any committed 4 KiB subpage in the enclosing `HOST_PAGE`
    /// outside `exclude_range` (if given) is non-writable (e.g. `PAGE_READONLY` or
    /// `PAGE_EXECUTE_READ`), requiring host `PROT_WRITE` to stay disabled.
    fn has_non_writable_subpage(&self, hpage: usize, exclude_range: Option<(usize, usize)>) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        let mut sub = hpage;
        while sub < hpage + HOST_PAGE {
            let excluded = exclude_range.is_some_and(|(s, e)| sub >= s && sub < e);
            if !excluded {
                if let Some((&_ss, sseg)) = self.segs.range(..=sub).next_back() {
                    if sub < sseg.end
                        && sseg.state == MEM_COMMIT
                        && !is_writable_prot(sseg.prot)
                    {
                        return true;
                    }
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Returns `true` if any committed 4 KiB subpage in the enclosing `HOST_PAGE`
    /// outside `exclude_range` (if given) has `PAGE_NOACCESS` or `PAGE_GUARD`.
    fn has_protected_subpage(&self, hpage: usize, exclude_range: Option<(usize, usize)>) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        let mut sub = hpage;
        while sub < hpage + HOST_PAGE {
            let excluded = exclude_range.is_some_and(|(s, e)| sub >= s && sub < e);
            if !excluded {
                if let Some((&_ss, sseg)) = self.segs.range(..=sub).next_back() {
                    if sub < sseg.end
                        && sseg.state == MEM_COMMIT
                        && ((sseg.prot & 0xFF) == PAGE_NOACCESS || (sseg.prot & PAGE_GUARD) != 0)
                    {
                        return true;
                    }
                }
            }
            sub += PAGE;
        }
        false
    }
    /// Returns `true` if any host page in `[hstart, hend)` contains a committed 4 KiB
    /// subpage outside `[start_page, end_page)`, meaning a host-page-granularity write-watch
    /// reset would discard dirty tracking for sibling guest pages outside the caller's range.
    fn has_committed_sibling_outside(&self, hstart: usize, hend: usize, start_page: usize, end_page: usize) -> bool {
        if HOST_PAGE <= PAGE {
            return false;
        }
        // Interior host pages have no guest siblings outside the query.
        for hp in [hstart, hend - HOST_PAGE] {
            let mut sub = hp;
            while sub < hp + HOST_PAGE {
                if sub < start_page || sub >= end_page {
                    if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                        if sub < seg.end && seg.state == MEM_COMMIT {
                            return true;
                        }
                    }
                }
                sub += PAGE;
            }
            if hstart + HOST_PAGE == hend {
                break;
            }
        }
        false
    }
    /// Rearm write-watch trapping on host page `hp` after clearing its dirty bit:
    /// inspects EVERY 4 KiB subpage in `[hp, hp + HOST_PAGE)` so a `PAGE_READONLY`
    /// first subpage never prevents stripping `PROT_WRITE` when a sibling subpage is
    /// writable, while preserving `PROT_NONE` if any subpage is `PAGE_GUARD`/`PAGE_NOACCESS`.
    unsafe fn rearm_write_watch_host_page(&self, hp: usize) -> bool {
        if self.has_protected_subpage(hp, None) {
            return true;
        }
        let mut has_writable = false;
        let mut non_write_prot = 0i32;
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if let Some((&_s, seg)) = self.segs.range(..=sub).next_back() {
                if sub < seg.end && seg.state == MEM_COMMIT {
                    if is_writable_prot(seg.prot) {
                        has_writable = true;
                    }
                    non_write_prot |= win_prot_to_host(seg.prot) & !libc::PROT_WRITE;
                }
            }
            sub += PAGE;
        }
        !has_writable || host_mprotect(hp, HOST_PAGE, non_write_prot) == 0
    }
}

/// Apply host protection for `[start, end)` inside `vm`, preserving `PROT_NONE` on
/// any enclosing 16 KiB host page that contains a `PAGE_GUARD` or `PAGE_NOACCESS`
/// sibling subpage outside `[start, end)`, keeping `PROT_WRITE` disabled whenever
/// any committed subpage on the host page is non-writable (so read-only subpages
/// still trap writes while valid writes to writable siblings are emulated), and
/// stripping `PROT_WRITE` on clean (not-yet-written) host pages with a writable
/// `MEM_WRITE_WATCH` subpage.
unsafe fn apply_range_host_prot(vm: &VmState, start: usize, end: usize, prot: u32, write_watch: bool) -> i32 {
    let base_host = win_prot_to_host(prot);
    let wants_none = (prot & 0xFF) == PAGE_NOACCESS || (prot & PAGE_GUARD) != 0;
    if wants_none {
        return host_mprotect(start, end - start, libc::PROT_NONE);
    }
    let mut hp = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    while hp < hend {
        let p = if vm.has_protected_subpage(hp, Some((start, end))) {
            libc::PROT_NONE
        } else {
            let is_dirty = vm.write_watch_dirty.contains(&hp);
            let mut host_prot = base_host;
            let mut has_non_writable = !is_writable_prot(prot);
            let mut arm_write_watch = !is_dirty && write_watch && is_writable_prot(prot);
            if HOST_PAGE > PAGE {
                let mut sub = hp;
                while sub < hp + HOST_PAGE {
                    if sub < start || sub >= end {
                        if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                            if sub < seg.end && seg.state == MEM_COMMIT {
                                host_prot |= win_prot_to_host(seg.prot);
                                if !is_writable_prot(seg.prot) {
                                    has_non_writable = true;
                                } else if !is_dirty
                                    && vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch)
                                {
                                    arm_write_watch = true;
                                }
                            }
                        }
                    }
                    sub += PAGE;
                }
            }
            if has_non_writable || arm_write_watch {
                host_prot & !libc::PROT_WRITE
            } else {
                host_prot
            }
        };
        let rc = host_mprotect(hp, HOST_PAGE, vm.host_page_protection(hp, p));
        if rc != 0 {
            return rc;
        }
        hp += HOST_PAGE;
    }
    0
}

/// Check buffers that will be copied with read_guest_io_bytes or
/// write_guest_io_bytes. A 4 KiB guest page may be accessible only through
/// the VM's staging path because its enclosing host page has a protected
/// sibling. This is not sufficient for a direct pointer dereference.
pub(crate) fn guest_io_accessible(addr: usize, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = addr.checked_add(len) else { return false };
    if addr == 0 || end > isize::MAX as usize {
        return false;
    }
    let mut at = addr;
    while at < end {
        // Check contiguous direct buffers one Mach region at a time.
        // Only the first blocked 4 KiB page needs a staging decision.
        let Some(blocked) = inaccessible(at, end - at, write) else { return true };
        let chunk = (PAGE - blocked % PAGE).min(end - blocked);
        let staged = if write {
            needs_io_write_staging(blocked, chunk)
        } else {
            needs_io_read_staging(blocked, chunk)
        };
        if !staged {
            return false;
        }
        // A PE can have an unaligned section boundary inside this page.
        // A readable first byte cannot authorize a denied suffix.
        let stop = blocked + chunk;
        if vm_lock().denied_byte(blocked, stop, write, true).is_some() {
            return false;
        }
        at = stop;
    }
    true
}

/// Returns `true` if `[addr, addr + len)` overlaps any VM-tracked host page whose
/// host `PROT_WRITE` is currently stripped while containing a logically writable 4 KiB
/// subpage (either a clean `MEM_WRITE_WATCH` page or a writable 4 KiB subpage sharing
/// a 16 KiB host page with a non-writable/protected sibling). Kernel read/recv syscalls
/// would otherwise fail with `EFAULT` when copying into such pages.
pub fn needs_io_write_staging(addr: usize, len: usize) -> bool {
    if len == 0
        || addr == 0
        || (!HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire)
            && !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire))
    {
        return false;
    }
    let start_hp = addr & !(HOST_PAGE - 1);
    let end = addr.saturating_add(len);
    let end_hp = end.saturating_add(HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let vm = vm_lock();
    let mut hp = start_hp;
    while hp < end_hp {
        let hp_end = hp + HOST_PAGE;
        if let Some((_, seg)) = vm.segs.range(..=hp).next_back().filter(|(_, s)| s.end > hp) {
            if seg.end >= hp_end {
                let seg_aligned_end = seg.end & !(HOST_PAGE - 1);
                if seg.state != MEM_COMMIT
                    || !is_writable_prot(seg.prot)
                    || (seg.prot & PAGE_GUARD) != 0
                {
                    hp = seg_aligned_end;
                    continue;
                }
                if let Some((b, a)) = vm.alloc_containing(hp) {
                    if !a.write_watch {
                        let alloc_aligned_end = b.saturating_add(a.size) & !(HOST_PAGE - 1);
                        let skip_to = seg_aligned_end.min(alloc_aligned_end);
                        if skip_to >= hp_end {
                            hp = skip_to;
                            continue;
                        }
                    }
                }
            }
        } else {
            let Some((&next_start, _)) = vm.segs.range(hp + 1..).next() else {
                return false;
            };
            if next_start >= hp_end {
                hp = next_start & !(HOST_PAGE - 1);
                continue;
            }
        }
        let is_dirty = vm.write_watch_dirty.contains(&hp);
        let mut has_writable_in_range = false;
        let mut has_clean_ww = false;
        let mut sub = hp;
        while sub < hp + HOST_PAGE {
            if sub + PAGE > addr && sub < end {
                if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                    if sub < seg.end
                        && seg.state == MEM_COMMIT
                        && is_writable_prot(seg.prot)
                        && (seg.prot & PAGE_GUARD) == 0
                    {
                        has_writable_in_range = true;
                        if !is_dirty && vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch) {
                            has_clean_ww = true;
                        }
                    }
                }
            }
            sub += PAGE;
        }
        if has_writable_in_range
            && (has_clean_ww
                || vm.has_non_writable_subpage(hp, None)
                || vm.has_protected_subpage(hp, None))
        {
            return true;
        }
        hp = match hp.checked_add(HOST_PAGE) {
            Some(next) => next,
            None => break,
        };
    }
    false
}

// Never publish this address to the guest. RAII also releases the
// first edge of a decommit if preparing the second edge fails.
struct WritableHostPage(u64);

#[cfg(target_vendor = "apple")]
impl Drop for WritableHostPage {
    fn drop(&mut self) {
        unsafe {
            extern "C" {
                static mach_task_self_: libc::mach_port_t;
                fn mach_vm_deallocate(task: libc::mach_port_t, address: u64, size: u64) -> i32;
            }
            let _ = mach_vm_deallocate(mach_task_self_, self.0, HOST_PAGE as u64);
        }
    }
}

#[cfg(target_vendor = "apple")]
unsafe fn writable_hpage_alias(hp: usize) -> Result<WritableHostPage, i32> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_remap(
            target_task: libc::mach_port_t,
            target_address: *mut u64,
            size: u64,
            mask: u64,
            flags: i32,
            src_task: libc::mach_port_t,
            src_address: u64,
            copy: i32,
            cur_protection: *mut i32,
            max_protection: *mut i32,
            inheritance: i32,
        ) -> i32;
        fn mach_vm_protect(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
            set_maximum: i32,
            new_protection: i32,
        ) -> i32;
    }
    const VM_FLAGS_ANYWHERE: i32 = 1;
    const VM_INHERIT_NONE: i32 = 2;
    const VM_PROT_READ: i32 = 1;
    const VM_PROT_WRITE: i32 = 2;

    let task = mach_task_self_;
    let mut alias: u64 = 0;
    let mut cur_prot: i32 = 0;
    let mut max_prot: i32 = 0;
    if mach_vm_remap(
        task,
        &mut alias,
        HOST_PAGE as u64,
        0,
        VM_FLAGS_ANYWHERE,
        task,
        hp as u64,
        0, // copy = FALSE: share the exact underlying physical page frame
        &mut cur_prot,
        &mut max_prot,
        VM_INHERIT_NONE,
    ) != 0
    {
        return Err(libc::EFAULT);
    }
    let page = WritableHostPage(alias);
    if mach_vm_protect(task, alias, HOST_PAGE as u64, 0, VM_PROT_READ | VM_PROT_WRITE) != 0 {
        return Err(libc::EFAULT);
    }
    Ok(page)
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn writable_hpage_alias(_hp: usize) -> Result<WritableHostPage, i32> {
    Err(libc::EFAULT)
}

/// Write `src` into offset `off_in_hp` of host page `hp` via an isolated ephemeral
/// `mach_vm_remap` alias mapping so the guest mapping at `hp` keeps its exact host
/// protection (`PROT_READ` / `PROT_NONE`) throughout — concurrent guest threads touching
/// read-only, no-access, or guard sibling subpages on `hp` are never exposed to a writable window.
unsafe fn copy_into_restricted_hpage_via_alias(hp: usize, off_in_hp: usize, src: &[u8]) -> Result<(), i32> {
    if off_in_hp > HOST_PAGE || src.len() > HOST_PAGE - off_in_hp {
        return Err(libc::EFAULT);
    }
    let alias = writable_hpage_alias(hp)?;
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    std::ptr::copy_nonoverlapping(src.as_ptr(), (alias.0 as *mut u8).add(off_in_hp), src.len());
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    Ok(())
}

/// Read `dst.len()` bytes from offset `off_in_hp` of host page `hp` via an isolated ephemeral
/// read-only `mach_vm_remap` alias mapping so the guest mapping at `hp` keeps `PROT_NONE`
/// throughout — concurrent guest threads touching `PAGE_GUARD` or `PAGE_NOACCESS` sibling
/// subpages on `hp` are never exposed and the guard bit is never consumed.
#[cfg(target_vendor = "apple")]
unsafe fn copy_from_restricted_hpage_via_alias(hp: usize, off_in_hp: usize, dst: &mut [u8]) -> Result<(), i32> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_remap(
            target_task: libc::mach_port_t,
            target_address: *mut u64,
            size: u64,
            mask: u64,
            flags: i32,
            src_task: libc::mach_port_t,
            src_address: u64,
            copy: i32,
            cur_protection: *mut i32,
            max_protection: *mut i32,
            inheritance: i32,
        ) -> i32;
        fn mach_vm_protect(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
            set_maximum: i32,
            new_protection: i32,
        ) -> i32;
        fn mach_vm_deallocate(
            target_task: libc::mach_port_t,
            address: u64,
            size: u64,
        ) -> i32;
    }
    const VM_FLAGS_ANYWHERE: i32 = 1;
    const VM_INHERIT_NONE: i32 = 2;
    const VM_PROT_READ: i32 = 1;

    let task = mach_task_self_;
    let mut alias: u64 = 0;
    let mut cur_prot: i32 = 0;
    let mut max_prot: i32 = 0;
    if mach_vm_remap(
        task,
        &mut alias,
        HOST_PAGE as u64,
        0,
        VM_FLAGS_ANYWHERE,
        task,
        hp as u64,
        0,
        &mut cur_prot,
        &mut max_prot,
        VM_INHERIT_NONE,
    ) != 0
    {
        return Err(libc::EFAULT);
    }
    if mach_vm_protect(task, alias, HOST_PAGE as u64, 0, VM_PROT_READ) != 0 {
        let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
        return Err(libc::EFAULT);
    }
    std::ptr::copy_nonoverlapping((alias as usize + off_in_hp) as *const u8, dst.as_mut_ptr(), dst.len());
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    let _ = mach_vm_deallocate(task, alias, HOST_PAGE as u64);
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
unsafe fn copy_from_restricted_hpage_via_alias(_hp: usize, _off_in_hp: usize, _dst: &mut [u8]) -> Result<(), i32> {
    Err(libc::EFAULT)
}

/// Returns `true` if `[addr, addr + len)` overlaps any VM-tracked host page kept `PROT_NONE`
/// due to a `PAGE_GUARD` or `PAGE_NOACCESS` sibling while containing a logically readable
/// 4 KiB subpage in `[addr, addr + len)` (so direct kernel `write`/`send` copyin would fail
/// with `EFAULT` unless staged through an isolated read-only alias).
pub fn needs_io_read_staging(addr: usize, len: usize) -> bool {
    if len == 0
        || addr == 0
        || !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire)
    {
        return false;
    }
    let start_hp = addr & !(HOST_PAGE - 1);
    let end = addr.saturating_add(len);
    let end_hp = end.saturating_add(HOST_PAGE - 1) & !(HOST_PAGE - 1);
    let vm = vm_lock();
    let mut hp = start_hp;
    while hp < end_hp {
        let hp_end = hp + HOST_PAGE;
        if let Some((_, seg)) = vm.segs.range(..=hp).next_back().filter(|(_, s)| s.end > hp) {
            if seg.end >= hp_end {
                // A uniform segment covering complete host pages is either wholly readable
                // (no protected sibling) or wholly protected/uncommitted (no readable subpage).
                hp = seg.end & !(HOST_PAGE - 1);
                continue;
            }
        } else {
            let Some((&next_start, _)) = vm.segs.range(hp + 1..).next() else {
                return false;
            };
            if next_start >= hp_end {
                hp = next_start & !(HOST_PAGE - 1);
                continue;
            }
        }
        if vm.has_protected_subpage(hp, None) {
            let mut sub = hp;
            while sub < hp + HOST_PAGE {
                if sub + PAGE > addr && sub < end {
                    if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                        if sub < seg.end
                            && seg.state == MEM_COMMIT
                            && (seg.prot & 0xFF) != PAGE_NOACCESS
                            && (seg.prot & PAGE_GUARD) == 0
                        {
                            return true;
                        }
                    }
                }
                sub += PAGE;
            }
        }
        hp = match hp.checked_add(HOST_PAGE) {
            Some(next) => next,
            None => break,
        };
    }
    false
}

/// Read `dst.len()` bytes from guest memory at `src` into `dst`, transparently copying any
/// readable 4 KiB subpage on a `PROT_NONE` 16 KiB host page through an isolated read-only
/// `mach_vm_remap` alias without consuming or exposing protected siblings.
///
/// Validates all touched VM-tracked 4 KiB subpages up front and returns `Err(libc::EFAULT)`
/// if any touched VM subpage is uncommitted, `PAGE_NOACCESS`, or `PAGE_GUARD`.
///
/// # Safety
/// Check unfamiliar buffers with `guest_io_accessible` first. The caller
/// must keep the mapping stable and the source and destination disjoint.
pub unsafe fn read_guest_io_bytes(src: *const u8, dst: &mut [u8]) -> Result<(), i32> {
    if dst.is_empty() {
        return Ok(());
    }
    let src_addr = src as usize;
    let Some(src_end) = src_addr.checked_add(dst.len()) else {
        return Err(libc::EFAULT);
    };
    if src_addr == 0 || src_end > isize::MAX as usize {
        return Err(libc::EFAULT);
    }
    if !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        std::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), dst.len());
        return Ok(());
    }
    read_io_locked(&vm_lock(), src_addr, src_end, dst)
}

// A staged buffer cannot use a direct OutputSpan. Pin the original view
// across both the generation check and the subpage alias copy.
fn checked_io_end(vm: &VmState, start: usize, len: usize, generation: u64) -> Result<usize, i32> {
    let (base, view) = vm.alloc_containing(start).ok_or(libc::EFAULT)?;
    let end = start.checked_add(len).ok_or(libc::EFAULT)?;
    if generation == 0 || view.generation != generation || end - base > view.size {
        return Err(libc::EFAULT);
    }
    Ok(end)
}

/// As `read_guest_io_bytes`, but only within one previously captured view.
pub(crate) unsafe fn read_guest_io_generation(src: *const u8, dst: &mut [u8], generation: u64) -> Result<(), i32> {
    let vm = vm_lock();
    let end = checked_io_end(&vm, src as usize, dst.len(), generation)?;
    read_io_locked(&vm, src as usize, end, dst)
}

unsafe fn read_io_locked(vm: &VmState, src_addr: usize, src_end: usize, dst: &mut [u8]) -> Result<(), i32> {
    if vm.denied_byte(src_addr, src_end, false, false).is_some() {
        return Err(libc::EFAULT);
    }
    let mut off = 0usize;
    while off < dst.len() {
        let cur = src_addr + off;
        let hp = cur & !(HOST_PAGE - 1);
        let hp_end = hp.saturating_add(HOST_PAGE);
        let chunk = (hp_end - cur).min(dst.len() - off);
        if vm.has_protected_subpage(hp, None) {
            copy_from_restricted_hpage_via_alias(hp, cur - hp, &mut dst[off..off + chunk])?;
        } else {
            std::ptr::copy_nonoverlapping(cur as *const u8, dst.as_mut_ptr().add(off), chunk);
        }
        off += chunk;
    }
    Ok(())
}

/// Copy `src` into guest memory at `dst`, transparently handling clean `MEM_WRITE_WATCH`
/// pages (marking only the actually written host pages dirty and lifting host `PROT_WRITE`)
/// and writable 4 KiB subpages sharing a 16 KiB host page with non-writable/protected siblings
/// (copying through an isolated writable `mach_vm_remap` alias so the guest mapping's sibling
/// protections are never loosened).
///
/// Validates all touched VM-tracked 4 KiB subpages before mutating memory and returns
/// `Err(libc::EFAULT)` if any touched VM subpage is uncommitted, non-writable, or `PAGE_GUARD`.
///
/// # Safety
/// Check unfamiliar buffers with `guest_io_accessible` first. The caller
/// must keep the mapping stable and the source and destination disjoint.
pub unsafe fn write_guest_io_bytes(dst: *mut u8, src: &[u8]) -> Result<(), i32> {
    if src.is_empty() {
        return Ok(());
    }
    let dst_addr = dst as usize;
    let Some(dst_end) = dst_addr.checked_add(src.len()) else {
        return Err(libc::EFAULT);
    };
    if dst_addr == 0 || dst_end > isize::MAX as usize {
        return Err(libc::EFAULT);
    }
    if !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire)
        && !HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire)
    {
        std::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
        return Ok(());
    }
    write_io_locked(&mut vm_lock(), dst_addr, dst_end, src)
}

/// As `write_guest_io_bytes`, but only within one previously captured view.
pub(crate) unsafe fn write_guest_io_generation(dst: *mut u8, src: &[u8], generation: u64) -> Result<(), i32> {
    let mut vm = vm_lock();
    let end = checked_io_end(&vm, dst as usize, src.len(), generation)?;
    write_io_locked(&mut vm, dst as usize, end, src)
}

/// Publish watched guest outputs in argument order under one VM lock, including
/// when one destination is on the stack. Acquire all restricted-page
/// aliases before exposing any results, e.g. an AddRef'd interface.
/// The caller holds all heap watches and supplies private source bytes.
pub(crate) unsafe fn write_guest_io_batch<const N: usize>(
    outputs: [(usize, Option<u64>, &[u8]); N],
) -> Option<()> {
    write_guest_io_records(outputs)
}

pub(crate) unsafe fn write_guest_io_records<'a>(
    outputs: impl IntoIterator<Item = (usize, Option<u64>, &'a [u8])>,
) -> Option<()> {
    let mut vm = vm_lock();
    let mut copies = Vec::new();
    let mut dirty = Vec::new();
    for (start, generation, bytes) in outputs {
        let end = start.checked_add(bytes.len())?;
        let watched = if let Some(id) = generation {
            checked_io_end(&vm, start, bytes.len(), id).ok()?;
            vm.alloc_containing(start)?.1.write_watch
        } else {
            if vm.alloc_containing(start).is_some() || vm.allocs.range(start..end).next().is_some() {
                return None;
            }
            false
        };
        if vm.denied_byte(start, end, true, generation.is_some()).is_some() {
            return None;
        }
        let mut at = start;
        while at < end {
            let hp = at & !(HOST_PAGE - 1);
            let stop = end.min(hp + HOST_PAGE);
            let restricted = generation.is_some()
                && (vm.has_protected_subpage(hp, None) || vm.has_non_writable_subpage(hp, None));
            let clean = watched && !vm.write_watch_dirty.contains(&hp);
            let alias = if restricted {
                Some(writable_hpage_alias(hp).ok()?)
            } else {
                if !clean && accessible_host_end(at, true)? < stop {
                    return None;
                }
                None
            };
            if clean && dirty.last() != Some(&hp) {
                dirty.push(hp);
            }
            copies.push((at, alias, &bytes[at - start..stop - start]));
            at = stop;
        }
    }
    for (i, &hp) in dirty.iter().enumerate() {
        vm.write_watch_dirty.insert(hp);
        if vm.restore_host_page_prot(hp) != 0 {
            for &page in &dirty[..=i] {
                vm.write_watch_dirty.remove(&page);
                vm.restore_host_page_prot(page);
            }
            return None;
        }
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    for (addr, alias, bytes) in &copies {
        let dst = alias.as_ref().map_or(*addr, |p| p.0 as usize + (*addr % HOST_PAGE));
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    Some(())
}

unsafe fn write_io_locked(vm: &mut VmState, dst_addr: usize, dst_end: usize, src: &[u8]) -> Result<(), i32> {
    if vm.denied_byte(dst_addr, dst_end, true, false).is_some() {
        return Err(libc::EFAULT);
    }
    // Copy host-page by host-page, recording write-watch dirty pages. When a restricted
    // sibling shares the 16 KiB host page, copy through an isolated writable alias so the
    // guest mapping stays PROT_READ/PROT_NONE throughout.
    let mut off = 0usize;
    while off < src.len() {
        let cur = dst_addr + off;
        let hp = cur & !(HOST_PAGE - 1);
        let hp_end = hp.saturating_add(HOST_PAGE);
        let chunk = (hp_end - cur).min(src.len() - off);
        let mut touches_ww = false;
        let mut sub = cur & !(PAGE - 1);
        let sub_end = (cur + chunk).saturating_add(PAGE - 1) & !(PAGE - 1);
        while sub < sub_end {
            if vm.alloc_containing(sub).is_some_and(|(_, a)| a.write_watch) {
                touches_ww = true;
                break;
            }
            sub += PAGE;
        }
        let has_restricted_sibling =
            vm.has_protected_subpage(hp, None) || vm.has_non_writable_subpage(hp, None);
        let was_clean_ww = touches_ww && !vm.write_watch_dirty.contains(&hp);
        if has_restricted_sibling {
            copy_into_restricted_hpage_via_alias(hp, cur - hp, &src[off..off + chunk])?;
            if touches_ww {
                vm.write_watch_dirty.insert(hp);
            }
        } else {
            if touches_ww {
                vm.write_watch_dirty.insert(hp);
            }
            if was_clean_ww && vm.restore_host_page_prot(hp) != 0 {
                vm.write_watch_dirty.remove(&hp);
                return Err(libc::EFAULT);
            }
            std::ptr::copy_nonoverlapping(src.as_ptr().add(off), cur as *mut u8, chunk);
        }
        off += chunk;
    }
    Ok(())
}

/// Record the enclosing host page of `addr` as dirty if it belongs to a
/// `MEM_WRITE_WATCH` allocation (used when a write is emulated on a 16 KiB host
/// page kept `PROT_NONE` for a `PAGE_GUARD`/`PAGE_NOACCESS` sibling).
pub fn mark_write_watch_dirty(addr: usize) {
    if !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let page = addr & !(PAGE - 1);
    let hpage = addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    if vm.alloc_containing(page).is_some_and(|(_, a)| a.write_watch) {
        vm.write_watch_dirty.insert(hpage);
    }
}

/// Handle a hardware write fault on a clean `MEM_WRITE_WATCH` host page.
///
/// Called from the host `SIGBUS`/`SIGSEGV` handler before guest exception dispatch.
/// Returns `true` when `fault_addr` lies in a committed, writable, non-guard page of
/// a `MEM_WRITE_WATCH` allocation and no sibling 4 KiB subpage on the same 16 KiB host
/// page is `PAGE_GUARD` or `PAGE_NOACCESS`: records the host page as written, enables
/// `PROT_WRITE`, and lets the faulting instruction retry natively.
///
/// When a sibling 4 KiB subpage is `PAGE_GUARD` or `PAGE_NOACCESS`, returns `false`
/// without altering host protection so the fault handler emulates the single store
/// without exposing the protected sibling.
pub unsafe fn try_handle_write_watch_fault(fault_addr: usize, is_write: bool) -> bool {
    if !is_write || !HAS_WRITE_WATCH_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    let page = fault_addr & !(PAGE - 1);
    let hpage = fault_addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    let Some((_, alloc)) = vm.alloc_containing(page) else {
        return false;
    };
    if !alloc.write_watch {
        return false;
    }
    let Some((&_s, &seg)) = vm.segs.range(..=page).next_back() else {
        return false;
    };
    if page >= seg.end
        || seg.state != MEM_COMMIT
        || !is_writable_prot(seg.prot)
        || (seg.prot & PAGE_GUARD) != 0
    {
        return false;
    }
    if vm.has_protected_subpage(hpage, Some((page, page + PAGE)))
        || vm.has_non_writable_subpage(hpage, Some((page, page + PAGE)))
    {
        return false;
    }
    vm.write_watch_dirty.insert(hpage);
    vm.restore_host_page_prot(hpage) == 0
}

/// Outcome of consuming a one-shot `PAGE_GUARD` bit on a faulting 4 KiB page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardConsumeResult {
    /// Logical protection before `PAGE_GUARD` was cleared.
    pub old_prot: u32,
    /// `true` when the enclosing 16 KiB host page had to remain `PROT_NONE` because
    /// another 4 KiB sibling subpage in the same host page still has `PAGE_GUARD` or
    /// `PAGE_NOACCESS` (callers must emulate the single faulting access rather than
    /// exposing sibling subpages).
    pub host_kept_none: bool,
}

/// Atomically consume a one-shot `PAGE_GUARD` bit on the faulting 4 KiB page and
/// restore host protection if no sibling 4 KiB subpage in the enclosing host page
/// still carries `PAGE_GUARD` or `PAGE_NOACCESS`.
///
/// Mirrors Windows clearing `PAGE_GUARD` before delivering `STATUS_GUARD_PAGE_VIOLATION`,
/// while preserving remaining 4 KiB sibling protections on 16 KiB Apple Silicon host pages.
pub unsafe fn consume_guard_page(fault_addr: usize) -> Option<GuardConsumeResult> {
    let page = fault_addr & !(PAGE - 1);
    let hpage = fault_addr & !(HOST_PAGE - 1);
    let mut vm = vm_lock();
    let (&_s, &seg) = vm.segs.range(..=page).next_back()?;
    if page >= seg.end || seg.state != MEM_COMMIT || (seg.prot & PAGE_GUARD) == 0 {
        return None;
    }
    let old_prot = seg.prot;
    let new_prot = old_prot & !PAGE_GUARD;
    vm.set_range(page, page + PAGE, MEM_COMMIT, new_prot);

    let sibling_protected = vm.has_protected_subpage(hpage, Some((page, page + PAGE)));

    if !sibling_protected {
        let _ = vm.restore_host_page_prot(hpage);
    }
    note_hpage_prot_change(page, page + PAGE);
    Some(GuardConsumeResult {
        old_prot,
        host_kept_none: sibling_protected,
    })
}

/// Register a PE image (or other host-managed range) so VirtualQuery
/// reports it as MEM_IMAGE with the given per-range protections.
pub fn register_image(base: usize, size: usize, ranges: &[(usize, usize, u32)]) {
    register_image_view(base, size, ranges, false);
}

/// Register synthetic DLL thunks separately from file-backed PE code.
pub fn register_builtin_image(base: usize, size: usize, ranges: &[(usize, usize, u32)]) {
    register_image_view(base, size, ranges, true);
}

fn register_image_view(base: usize, size: usize, ranges: &[(usize, usize, u32)], builtin_image: bool) {
    let mut vm = vm_lock();
    vm.allocs.insert(base, Alloc {
        size, prot: PAGE_EXECUTE_WRITECOPY, kind: MEM_IMAGE, pagefile: false, builtin_image,
        write_watch: false, placeholder: Placeholder::Ordinary,
        generation: next_generation().map_or(0, |n| n + 1),
    });
    vm.set_range(base, base + size, MEM_COMMIT, PAGE_READONLY);
    for &(s, e, p) in ranges {
        vm.set_range(s, e, MEM_COMMIT, p);
    }
    if size > 0 && !HAS_NOACCESS_IN_IMAGE.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some(end) = base.checked_add(size) {
            let idx = IMAGE_RANGE_COUNT.load(std::sync::atomic::Ordering::Relaxed);
            if idx < MAX_IMAGE_RANGES {
                IMAGE_RANGES[idx].0.store(base, std::sync::atomic::Ordering::Relaxed);
                IMAGE_RANGES[idx].1.store(end, std::sync::atomic::Ordering::Relaxed);
                IMAGE_RANGE_COUNT.store(idx + 1, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

/// Identity of the PE containing the entire span. Static COM tables can
/// survive a callback only while the original image is still registered.
pub(crate) fn image_generation(addr: usize, len: usize) -> Option<u64> {
    let (base, view) = vm_lock().alloc_containing(addr)?;
    (view.kind == MEM_IMAGE && !view.builtin_image && view.generation != 0
        && len != 0 && addr.checked_add(len)? - base <= view.size)
        .then_some(view.generation)
}

/// Track registered callback code across unload and same-address replacement.
/// Executable allocations cannot use the writable heap reservation API.
pub(crate) fn callback_generation(addr: usize) -> Option<u64> {
    allocation_generation(addr)
}

/// A pagefile-backed view has no file identity. Its allocation generation
/// still distinguishes a guest unmap/remap at exactly the same address.
pub(crate) fn allocation_generation(addr: usize) -> Option<u64> {
    let mut vm = vm_lock();
    let (base, view) = vm.alloc_containing(addr)?;
    if view.builtin_image || !matches!(view.kind, MEM_IMAGE | MEM_PRIVATE | MEM_MAPPED) {
        return None;
    }
    if view.generation != 0 {
        return Some(view.generation);
    }
    let generation = next_generation().ok()?.checked_add(1)?;
    vm.allocs.get_mut(&base)?.generation = generation;
    Some(generation)
}

// A dirty write-watch page may currently be host-writable. Re-arming the
// watch changes that without changing the identity of the reservation.
pub(crate) fn write_watch_allocation(addr: usize) -> bool {
    vm_lock().alloc_containing(addr).is_some_and(|(_, view)| view.write_watch)
}

/// Returns `true` if `addr` lies inside a guest-owned allocation tracked in `VM`
/// (registered PE image, `VirtualAlloc`, or `MapViewOfFile` — never host Mach-O code).
pub fn is_guest_vm_addr(addr: usize) -> bool {
    let page = addr & !(PAGE - 1);
    vm_lock().alloc_containing(page).is_some()
}

/// Returns `true` strictly if `addr` lies inside a committed, executable guest-owned
/// private or mapped virtual memory allocation (`VirtualAlloc` / `MapViewOfFile`),
/// excluding `MEM_IMAGE` (synthetic builtins are handled separately from real guest PEs),
/// uncommitted `MEM_RESERVE`, non-executable pages, `PAGE_NOACCESS`, and `PAGE_GUARD`.
pub fn is_guest_exec_vm_addr(addr: usize) -> bool {
    if addr == 0 {
        return false;
    }
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    let Some((_, alloc)) = vm.alloc_containing(page) else {
        return false;
    };
    if alloc.kind != MEM_PRIVATE && alloc.kind != MEM_MAPPED {
        return false;
    }
    let Some((&_s, seg)) = vm.segs.range(..=page).next_back() else {
        return false;
    };
    page < seg.end
        && seg.state == MEM_COMMIT
        && is_exec(seg.prot)
        && (seg.prot & 0xFF) != PAGE_NOACCESS
        && (seg.prot & PAGE_GUARD) == 0
}

/// Returns `false` if any 16 KiB host page overlapping `[addr, addr + len)` contains
/// a `PAGE_NOACCESS`, `PAGE_GUARD`, or uncommitted (`MEM_RESERVE`) guest page that would
/// fault a speculative read (such as JIT successor flag-liveness lookahead).
/// Fast-paths lock-free when the process has never created protected/noaccess pages.
pub fn is_speculative_read_safe(addr: usize, len: usize) -> bool {
    if !HAS_NOACCESS_PAGES.load(std::sync::atomic::Ordering::Acquire) {
        return true;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    let hstart = addr & !(HOST_PAGE - 1);
    let Some(hend) = end.checked_add(HOST_PAGE - 1).map(|v| v & !(HOST_PAGE - 1)) else {
        return false;
    };
    if !HAS_NOACCESS_IN_IMAGE.load(std::sync::atomic::Ordering::Acquire) {
        let count = IMAGE_RANGE_COUNT.load(std::sync::atomic::Ordering::Acquire);
        for slot in &IMAGE_RANGES[..count] {
            let lo = slot.0.load(std::sync::atomic::Ordering::Relaxed);
            let hi = slot.1.load(std::sync::atomic::Ordering::Relaxed);
            if hstart >= lo && hend <= hi {
                return true;
            }
        }
    }
    let vm = vm_lock();
    let mut sub = hstart;
    while sub < hend {
        if let Some((_, seg)) = vm.segs.range(..=sub).next_back().filter(|(_, s)| sub < s.end) {
            if seg.state != MEM_COMMIT
                || (seg.prot & 0xFF) == PAGE_NOACCESS
                || (seg.prot & PAGE_GUARD) != 0
            {
                return false;
            }
            let Some(next) = seg.end.checked_next_multiple_of(PAGE) else {
                return true;
            };
            sub = next.max(sub + PAGE);
        } else {
            let Some((&next_start, _)) = vm.segs.range(sub + 1..hend).next() else {
                return true;
            };
            let Some(next) = next_start.checked_next_multiple_of(PAGE) else {
                return true;
            };
            sub = next.max(sub + PAGE);
        }
    }
    true
}

pub fn update_protection(start: usize, end: usize, prot: u32) {
    let mut vm = vm_lock();
    vm.set_range(start, end, MEM_COMMIT, prot);
}

/// Record a mapped view at `[base, base + size)` in VM tracking (used by MapViewOfFile / MapViewOfFile3).
pub fn register_mapped_view(base: usize, size: usize, prot: u32) {
    if let Some((_, rounded)) = register_section_view(base, size, prot, false) {
        notify_section_code_region(base, rounded, prot);
    }
}

pub(super) fn notify_section_code_region(base: usize, rounded: usize, prot: u32) {
    if is_exec(prot) {
        note_code_region(base, base + rounded);
    }
}

/// Register a guest `MEM_MAPPED` view under `VM` with a fresh even non-zero
/// generation. Callers holding `file::views()` must invoke
/// [`notify_section_code_region`] only after releasing both `VM` and `views()`.
pub(super) fn register_section_view(
    base: usize,
    size: usize,
    prot: u32,
    pagefile: bool,
) -> Option<(u64, usize)> {
    // Wine kernel32/tests/virtual.c queries a 4090-byte section as 4096
    // bytes. A page walker advancing by RegionSize must leave the last
    // guest page. The file layer keeps the original byte extent for I/O.
    let rounded = size
        .checked_next_multiple_of(PAGE)
        .filter(|&len| len != 0 && base.checked_add(len).is_some())?;
    let generation = next_generation().ok()?.checked_add(1)?;
    let mut vm = vm_lock();
    if vm.alloc_containing(base).is_some()
        || vm.owned_padding_end(base).is_some()
        || vm.allocs.range(base..base + rounded).next().is_some()
    {
        return None;
    }
    vm.allocs.insert(base, Alloc {
        size: rounded,
        prot,
        kind: MEM_MAPPED,
        pagefile,
        builtin_image: false,
        write_watch: false,
        placeholder: Placeholder::Ordinary,
        generation,
    });
    vm.set_range(base, base + rounded, MEM_COMMIT, prot);
    Some((generation, rounded))
}

/// Unmap a guest `MapViewOfFile*` view atomically under `VM`.
///
/// Performs `libc::munmap` while holding `VM` before removing `vm.allocs` and
/// `vm.segs` so no untracked live host mapping window exists for concurrent
/// `VirtualProtect`, `OutputBatch`, or same-address `mmap` callers. Verifies
/// `generation` so a stale view record can never unmap a foreign allocation or
/// a kernel-owned `ReadOnlyBatchView`.
pub(super) unsafe fn unmap_section_view(
    base: usize,
    raw_len: usize,
    generation: u64,
) -> Result<Option<(usize, bool)>, i32> {
    let mut vm = vm_lock();
    let Some(&alloc) = vm.allocs.get(&base) else {
        return Ok(None);
    };
    if alloc.kind != MEM_MAPPED
        || alloc.is_readonly_batch_view()
        || generation == 0
        || generation & 1 != 0
        || alloc.generation != generation
    {
        return Ok(None);
    }
    let end = base + alloc.size;
    let was_exec = is_exec(alloc.prot)
        || vm.segs.range(base..end).any(|(_, seg)| seg.state == MEM_COMMIT && is_exec(seg.prot));
    if libc::munmap(base as *mut c_void, raw_len) != 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL));
    }
    vm.allocs.remove(&base);
    vm.remove_range(base, end);
    vm.clear_tracking_in(base, end);
    Ok(Some((alloc.size, was_exec)))
}

/// Verify under `VM` that a previously snapshotted pagefile section view still
/// belongs to the same mapping generation and that every guest page in
/// `[base, base + rounded)` is currently committed and readable.
pub(super) fn section_view_readable(base: usize, rounded: usize, generation: u64) -> bool {
    if base == 0 || rounded == 0 || generation == 0 || generation & 1 != 0 {
        return false;
    }
    let Some(end) = base.checked_add(rounded).filter(|&e| e <= isize::MAX as usize) else {
        return false;
    };
    let vm = vm_lock();
    let Some(&alloc) = vm.allocs.get(&base) else {
        return false;
    };
    if alloc.kind != MEM_MAPPED
        || !alloc.pagefile
        || alloc.is_readonly_batch_view()
        || alloc.generation != generation
        || alloc.size != rounded
    {
        return false;
    }
    if vm.denied_byte(base, end, false, true).is_some() {
        return false;
    }
    let mut at = base;
    while at < end {
        let hp = at & !(HOST_PAGE - 1);
        let stop = end.min(hp + HOST_PAGE);
        if !vm.has_protected_subpage(hp, None) {
            let Some(host_end) = accessible_host_end(at, false) else {
                return false;
            };
            if host_end < stop {
                return false;
            }
        }
        at = stop;
    }
    true
}

pub fn unregister_mapped_view(base: usize, size: usize) {
    let mut vm = vm_lock();
    if vm.allocs.get(&base).is_some_and(|view| view.is_readonly_batch_view()) {
        return;
    }
    let size = vm.allocs.remove(&base).map_or(size, |view| view.size);
    vm.remove_range(base, base + size);
    vm.clear_reset(base, base + size);
}

/// Total bytes currently `MEM_COMMIT` inside guest `MEM_PRIVATE` `VirtualAlloc` regions.
pub fn committed_private_bytes() -> u64 {
    let vm = vm_lock();
    let mut total = 0u64;
    for (&start, seg) in &vm.segs {
        if seg.state == MEM_COMMIT {
            if let Some((_, a)) = vm.alloc_containing(start) {
                if a.kind == MEM_PRIVATE {
                    total = total.saturating_add(seg.end.saturating_sub(start) as u64);
                }
            }
        }
    }
    total
}

unsafe fn mmap_reserve(addr: usize, size: usize) -> Option<usize> {
    let p = libc::mmap(addr as *mut c_void, size, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
    if p == libc::MAP_FAILED {
        return None;
    }
    Some(p as usize)
}

/// Reserve `size` bytes aligned to `align` (or exactly at `addr` if non-zero).
unsafe fn reserve_aligned(addr: usize, size: usize, align: usize) -> Option<usize> {
    let align = align.max(GRANULARITY);
    // Own every host page containing the guest extent. In particular the
    // trailing munmap must never begin in the last 16 KiB host page.
    let size = size.checked_add(HOST_PAGE - 1)? & !(HOST_PAGE - 1);
    if addr != 0 {
        let p = mmap_reserve(addr, size)?;
        if p != addr {
            libc::munmap(p as *mut c_void, size);
            return None;
        }
        return Some(p);
    }
    let reserve_len = size.checked_add(align)?;
    let p = mmap_reserve(0, reserve_len)?;
    let aligned = (p + align - 1) & !(align - 1);
    if aligned > p {
        libc::munmap(p as *mut c_void, aligned - p);
    }
    let tail = p + size + align - (aligned + size);
    if tail > 0 {
        libc::munmap((aligned + size) as *mut c_void, tail);
    }
    Some(aligned)
}

/// Ask the Darwin allocator to satisfy a large alignment mask directly.
/// No extra virtual range proportional to the requested alignment is needed.
#[cfg(target_os = "macos")]
unsafe fn reserve_large_alignment(size: usize, align: usize) -> Option<usize> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_map(
            task: libc::mach_port_t,
            address: *mut u64,
            size: u64,
            mask: u64,
            flags: i32,
            object: libc::mach_port_t,
            offset: u64,
            copy: i32,
            protection: i32,
            maximum: i32,
            inheritance: u32,
        ) -> i32;
    }
    if !align.is_power_of_two() || align > MAX_USER || size == 0 {
        return None;
    }
    const VM_FLAGS_ANYWHERE: i32 = 1;
    const VM_INHERIT_COPY: u32 = 1;
    // Same maximum as an ordinary MAP_ANON | MAP_PRIVATE reservation.
    // The actual mapping starts PROT_NONE. Only host_mprotect enables
    // access, retaining its usual ARM64 W^X restrictions.
    const VM_PROT_ALL: i32 = 7;
    let len = size.checked_next_multiple_of(HOST_PAGE)?;
    let mut address = 0u64;
    let rc = mach_vm_map(
        mach_task_self_, &mut address, len as u64, (align - 1) as u64, VM_FLAGS_ANYWHERE,
        0, 0, 0, libc::PROT_NONE, VM_PROT_ALL, VM_INHERIT_COPY,
    );
    if rc != 0 {
        return None;
    }
    let base = address as usize;
    if base == 0 || base % align != 0 || base.checked_add(size - 1).is_none_or(|end| end > MAX_USER) {
        libc::munmap(base as *mut c_void, len);
        return None;
    }
    Some(base)
}

/// Reserve one anonymous allocation within the inclusive guest address
/// limits. Darwin may relocate a hint. Check the returned address before
/// publishing it and release only the newly owned mapping on failure.
unsafe fn reserve_bounded(
    size: usize,
    requirements: MemAddressRequirements,
    top_down: bool,
) -> Option<usize> {
    let align = requirements.alignment.max(GRANULARITY);
    let low = requirements.lowest_starting_address.max(GRANULARITY);
    let high = match requirements.highest_ending_address {
        0 => MAX_USER,
        explicit => explicit,
    };
    let first = low.checked_next_multiple_of(align)?;
    let last = (high + 1).checked_sub(size)? & !(align - 1);
    if first > last {
        return None;
    }
    let len = size.checked_next_multiple_of(HOST_PAGE)?;
    let fits = |p: usize| (first..=last).contains(&p) && p % align == 0;

    // Try the requested end of the interval first, then the opposite end.
    // A displaced but unaligned result gives one further nearby hint. This
    // bounds the work even for huge, sparse intervals and avoids reserving
    // alignment-sized padding or scanning the host address space.
    let bottom = if requirements.lowest_starting_address != 0 || first == last { first } else { 0 };
    let hints = if top_down { [last, bottom] } else { [bottom, last] };
    for (index, &hint) in hints.iter().enumerate() {
        if index == 1 && hint == hints[0] {
            break;
        }
        let Some(p) = mmap_reserve(hint, len) else { continue };
        if fits(p) {
            return Some(p);
        }
        libc::munmap(p as *mut c_void, len);
        let Some(next) = p.checked_next_multiple_of(align) else { continue };
        if !fits(next) || next == hint || next == hints[1] {
            continue;
        }
        let Some(q) = mmap_reserve(next, len) else { continue };
        if fits(q) {
            return Some(q);
        }
        libc::munmap(q as *mut c_void, len);
    }
    None
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum NtVmError {
    InvalidHandle,
    AccessDenied,
    InvalidParameter,
    InvalidPageProtection,
    ConflictingAddresses,
    NoMemory,
    PrivilegeNotHeld,
    MemoryNotAllocated,
    FreeVmNotAtBase,
    UnableToFreeVm,
    NotCommitted,
    AccessViolation,
}

impl NtVmError {
    pub(super) fn to_win32(self) -> u32 {
        match self {
            Self::InvalidHandle => err::ERROR_INVALID_HANDLE,
            Self::AccessDenied => err::ERROR_ACCESS_DENIED,
            Self::InvalidParameter | Self::InvalidPageProtection => err::ERROR_INVALID_PARAMETER,
            Self::ConflictingAddresses
            | Self::MemoryNotAllocated
            | Self::FreeVmNotAtBase
            | Self::UnableToFreeVm
            | Self::NotCommitted => err::ERROR_INVALID_ADDRESS,
            Self::NoMemory => err::ERROR_NOT_ENOUGH_MEMORY,
            Self::PrivilegeNotHeld => err::ERROR_PRIVILEGE_NOT_HELD,
            Self::AccessViolation => err::ERROR_NOACCESS,
        }
    }
}

pub(crate) fn check_vm_process_handle(proc_: HANDLE) -> Result<(), NtVmError> {
    if is_self_process_handle(proc_) {
        Ok(())
    } else if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
        Err(NtVmError::AccessDenied)
    } else {
        Err(NtVmError::InvalidHandle)
    }
}

pub unsafe fn virtual_alloc(addr: usize, size: usize, ty: u32, prot: u32) -> Result<usize, u32> {
    virtual_alloc_aligned(addr, size, ty, prot, GRANULARITY)
}

pub unsafe fn virtual_alloc_aligned(addr: usize, size: usize, ty: u32, prot: u32, align: usize) -> Result<usize, u32> {
    let r = virtual_alloc_aligned_detailed(addr, size, ty, prot, align);
    match r {
        Ok((win32_p, nt_base, nt_size)) => {
            if is_exec(prot) && ty & MEM_COMMIT != 0 {
                note_code_region(nt_base, nt_base.saturating_add(nt_size));
            }
            Ok(win32_p)
        }
        Err(e) => Err(e.to_win32()),
    }
}

pub(crate) unsafe fn nt_virtual_alloc(
    proc_: HANDLE,
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    align: usize,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    let (_, nt_base, nt_size) = virtual_alloc_aligned_detailed(addr, size, ty, prot, align)?;
    if is_exec(prot) && ty & MEM_COMMIT != 0 {
        note_code_region(nt_base, nt_base.saturating_add(nt_size));
    }
    Ok((nt_base, nt_size))
}

unsafe fn virtual_alloc_extended(
    addr: usize, size: usize, ty: u32, prot: u32, ext: *const c_void, count: u32,
) -> Result<(usize, usize, usize), NtVmError> {
    let requirements = parse_extended_requirements(ext, count)?;
    if addr != 0 && (requirements.lowest_starting_address != 0
        || requirements.highest_ending_address != 0
        || requirements.alignment != 0)
    {
        return Err(NtVmError::InvalidParameter);
    }
    let (result, base, len) = virtual_alloc_with_requirements(addr, size, ty, prot, requirements)?;
    if is_exec(prot) && ty & MEM_COMMIT != 0 {
        note_code_region(base, base.saturating_add(len));
    }
    Ok((result, base, len))
}

pub(crate) unsafe fn nt_virtual_alloc_extended(
    proc_: HANDLE, addr: usize, size: usize, ty: u32, prot: u32, ext: *const c_void, count: u32,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    let (_, base, len) = virtual_alloc_extended(addr, size, ty, prot, ext, count)?;
    Ok((base, len))
}

impl Alloc {
    // Only runtime-owned reservations have odd generations. Guest VirtualAlloc
    // with identical protection flags must never acquire this heap's privileges.
    fn is_code_heap(self) -> bool {
        self.kind == MEM_PRIVATE && self.generation & 1 != 0 && self.prot == PAGE_EXECUTE_READWRITE
    }

    // Kernel-published read-only DWM batch views carry a private odd generation
    // on a MEM_MAPPED PAGE_READONLY record (SEC_NO_CHANGE). Guest MapViewOfFile
    // views always start at generation 0 or receive even tracking IDs.
    fn is_readonly_batch_view(self) -> bool {
        self.kind == MEM_MAPPED && self.generation & 1 != 0 && self.prot == PAGE_READONLY
    }

    // Wine 12.0-rc2 dlls/ntdll/unix/virtual.c, set_protection. Check the
    // original grant even when the view has since been made read-only.
    fn permits_protection(self, requested: u32) -> bool {
        match self.kind {
            MEM_PRIVATE => !self.is_code_heap() && !is_writecopy_prot(requested),
            MEM_MAPPED => {
                if self.is_readonly_batch_view() {
                    return false;
                }
                let original = self.prot & 0xff;
                let access = requested & 0xff;
                if access == PAGE_NOACCESS {
                    return true;
                }
                if original == PAGE_NOACCESS || (is_exec(access) && !is_exec(original)) {
                    return false;
                }
                if original == PAGE_EXECUTE {
                    return access == PAGE_EXECUTE;
                }
                // mprotect cannot turn a shared mapping into a private
                // copy. A successful write-copy upgrade would write the
                // original file. Only restore the mapping's own write mode.
                !is_writable_prot(access)
                    || (is_writable_prot(original) && is_writecopy_prot(access) == is_writecopy_prot(original))
            }
            // Loader-managed PE sections have separate per-section rights.
            _ => true,
        }
    }
}

unsafe fn virtual_alloc_aligned_detailed(
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    align: usize,
) -> Result<(usize, usize, usize), NtVmError> {
    let requirements = MemAddressRequirements { alignment: align, ..Default::default() };
    virtual_alloc_with_requirements(addr, size, ty, prot, requirements)
}

unsafe fn virtual_alloc_with_requirements(
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    requirements: MemAddressRequirements,
) -> Result<(usize, usize, usize), NtVmError> {
    virtual_alloc_tagged(addr, size, ty, prot, requirements, 0)
}

unsafe fn virtual_alloc_tagged(
    addr: usize,
    size: usize,
    ty: u32,
    prot: u32,
    requirements: MemAddressRequirements,
    generation: u64,
) -> Result<(usize, usize, usize), NtVmError> {
    const SUPPORTED: u32 = MEM_RESERVE | MEM_COMMIT | MEM_TOP_DOWN | MEM_WRITE_WATCH | MEM_RESET
        | MEM_RESET_UNDO | MEM_LARGE_PAGES | MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER;
    if size == 0 || ty & !SUPPORTED != 0 {
        return Err(NtVmError::InvalidParameter);
    }
    if memdiag() && (prot & 0xF0 != 0 || ty & MEM_RESET != 0) {
        memdiag_log(format_args!("VirtualAlloc(addr={addr:#x}, size={size:#x}, ty={ty:#x}, prot={prot:#x})"));
    }
    if validate_page_prot(prot).is_err() {
        return Err(NtVmError::InvalidPageProtection);
    }
    let placeholder = ty & MEM_RESERVE_PLACEHOLDER != 0;
    let replace = ty & MEM_REPLACE_PLACEHOLDER != 0;
    if (placeholder
        && (prot != PAGE_NOACCESS
            || ty & MEM_RESERVE == 0
            || ty & !(MEM_RESERVE | MEM_RESERVE_PLACEHOLDER | MEM_TOP_DOWN) != 0))
        || (replace
            && (ty & MEM_RESERVE == 0
                || ty & !(MEM_RESERVE | MEM_REPLACE_PLACEHOLDER | MEM_COMMIT | MEM_WRITE_WATCH | MEM_TOP_DOWN) != 0))
    {
        return Err(NtVmError::InvalidParameter);
    }
    if ty & MEM_LARGE_PAGES != 0 {
        // Per Microsoft Learn (VirtualAlloc / Large-Page Support):
        // - MEM_LARGE_PAGES requires MEM_RESERVE | MEM_COMMIT, cannot combine with
        //   MEM_WRITE_WATCH, PAGE_GUARD, or PAGE_NOACCESS, and requires 2 MiB
        //   multiple size and address alignment.
        // - Even with valid parameters, Windows fails with ERROR_PRIVILEGE_NOT_HELD
        //   when the process token lacks SeLockMemoryPrivilege (and Apple Silicon
        //   XNU does not expose 2 MiB user superpages).
        if (ty & (MEM_RESERVE | MEM_COMMIT)) != (MEM_RESERVE | MEM_COMMIT)
            || (ty & MEM_WRITE_WATCH) != 0
            || (prot & PAGE_GUARD) != 0
            || (prot & 0xFF) == PAGE_NOACCESS
            || (size % LARGE_PAGE_SIZE) != 0
            || (addr != 0 && (addr % LARGE_PAGE_SIZE) != 0)
        {
            return Err(NtVmError::InvalidParameter);
        }
        return Err(NtVmError::PrivilegeNotHeld);
    }
    if ty & MEM_WRITE_WATCH != 0 && (ty & MEM_RESERVE) == 0 {
        // Per Microsoft Learn (VirtualAlloc): MEM_WRITE_WATCH must be specified with MEM_RESERVE.
        return Err(NtVmError::InvalidParameter);
    }
    if (prot & PAGE_GUARD) != 0 && (ty & MEM_COMMIT) == 0 && (ty & (MEM_RESET | MEM_RESET_UNDO)) == 0 {
        // Guard pages only apply to committed pages.
        return Err(NtVmError::InvalidParameter);
    }
    if ty & (MEM_RESET | MEM_RESET_UNDO) != 0 {
        // VirtualAlloc documents both operations as mutually exclusive
        // with all other allocation flags. Protection is validated above.
        if !matches!(ty, MEM_RESET | MEM_RESET_UNDO) {
            return Err(NtVmError::InvalidParameter);
        }
        let start = addr & !(PAGE - 1);
        let raw_end = addr.checked_add(size).ok_or(NtVmError::InvalidParameter)?;
        let end = raw_end.checked_next_multiple_of(PAGE).ok_or(NtVmError::InvalidParameter)?;
        let mut vm = vm_lock();
        let Some((base, view)) = vm.alloc_containing(start) else {
            return Err(NtVmError::ConflictingAddresses);
        };
        // Wine kernel32/tests/virtual.c exercises resets on pagefile
        // sections and reservations. Never discard a file or PE mapping.
        if end - base > view.size || view.placeholder == Placeholder::Free || view.is_code_heap()
            || view.is_readonly_batch_view()
            || (view.kind != MEM_PRIVATE && !(view.kind == MEM_MAPPED && view.pagefile))
        {
            return Err(NtVmError::ConflictingAddresses);
        }
        if ty == MEM_RESET {
            // MEM_RESET is advisory. A range smaller than a host page can
            // keep all its data, and an undo of that range then succeeds.
            vm.reset_registered_pages(addr, raw_end)?;
        } else {
            vm.undo_registered_reset(start, end)?;
        }
        return Ok((addr, start, end - start));
    }
    // New reservations (including placeholder replacements) are
    // anonymous private memory. Write-copy requires a section view.
    if (ty & MEM_RESERVE != 0 || (addr == 0 && ty & MEM_COMMIT != 0)) && is_writecopy_prot(prot) {
        return Err(NtVmError::InvalidPageProtection);
    }
    let write_watch = (ty & MEM_WRITE_WATCH) != 0;
    if write_watch {
        HAS_WRITE_WATCH_PAGES.store(true, std::sync::atomic::Ordering::Release);
    }
    let mut vm = vm_lock();
    if replace {
        let Some((base, old)) = vm.alloc_containing(addr) else {
            return Err(NtVmError::InvalidParameter);
        };
        let Some(sz) = size.checked_add(PAGE - 1).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        if base != addr || sz != old.size {
            return Err(NtVmError::ConflictingAddresses);
        }
        if old.kind != MEM_PRIVATE || old.placeholder != Placeholder::Free {
            return Err(NtVmError::InvalidParameter);
        }
        if ty & MEM_COMMIT != 0 {
            if apply_range_host_prot(&vm, base, base + sz, prot, write_watch) != 0 {
                // A multi-page protection change can fail after the first page.
                host_mprotect(base, sz, libc::PROT_NONE);
                return Err(NtVmError::InvalidParameter);
            }
            vm.set_range(base, base + sz, MEM_COMMIT, prot);
            if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
                note_hpage_prot_change(base, base + sz);
            }
        }
        vm.allocs.insert(base, Alloc { prot, write_watch, placeholder: Placeholder::Replaced, ..old });
        return Ok((addr, base, sz));
    }
    if ty & (MEM_RESERVE | MEM_RESERVE_PLACEHOLDER) != 0 || (addr == 0 && ty & MEM_COMMIT != 0) {
        let a = addr & !(GRANULARITY - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let sz = end - if addr != 0 { a } else { 0 };
        // Preserve the guaranteed alignment path for ordinary allocations.
        // Hints alone can land in small holes even with ample free space.
        // Avoid alignment-sized padding for oversized alignment requests.
        let bounded = requirements.lowest_starting_address != 0 || requirements.highest_ending_address != 0;
        let reserved = if addr == 0 && bounded {
            reserve_bounded(sz, requirements, ty & MEM_TOP_DOWN != 0)
        } else if addr == 0 && requirements.alignment > LARGE_PAGE_SIZE {
            #[cfg(target_os = "macos")]
            let mapping = reserve_large_alignment(sz, requirements.alignment);
            #[cfg(not(target_os = "macos"))]
            let mapping = reserve_bounded(sz, requirements, ty & MEM_TOP_DOWN != 0);
            mapping
        } else {
            reserve_aligned(a, sz, requirements.alignment)
        };
        let base = reserved.ok_or(if addr != 0 {
            NtVmError::ConflictingAddresses
        } else {
            NtVmError::NoMemory
        })?;
        let placeholder = if placeholder { Placeholder::Free } else { Placeholder::Ordinary };
        vm.allocs.insert(base, Alloc {
            size: sz, prot, kind: MEM_PRIVATE, pagefile: false, builtin_image: false, write_watch, placeholder, generation,
        });
        vm.set_range(base, base + sz, MEM_RESERVE, 0);
        if ty & MEM_COMMIT != 0 {
            if apply_range_host_prot(&vm, base, base + sz, prot, write_watch) != 0 {
                // No guest pointer was published. Release the entire new
                // reservation, even if the host protected a prefix first.
                libc::munmap(base as *mut c_void, sz);
                vm.allocs.remove(&base);
                vm.remove_range(base, base + sz);
                vm.clear_tracking_in(base, base + sz);
                return Err(NtVmError::InvalidParameter);
            }
            vm.set_range(base, base + sz, MEM_COMMIT, prot);
            if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
                note_hpage_prot_change(base, base + sz);
            }
        }
        let win32_p = if addr != 0 { addr & !(PAGE - 1) } else { base };
        return Ok((win32_p, base, sz));
    }
    if ty & MEM_COMMIT != 0 {
        if addr == 0 {
            return Err(NtVmError::ConflictingAddresses);
        }
        let start = addr & !(PAGE - 1);
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::InvalidParameter);
        };
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::ConflictingAddresses);
        };
        if end > b + a.size || a.placeholder == Placeholder::Free {
            return Err(NtVmError::ConflictingAddresses);
        }
        if !a.permits_protection(prot) {
            return Err(NtVmError::InvalidPageProtection);
        }
        if apply_range_host_prot(&vm, start, end, prot, a.write_watch) != 0 {
            return Err(NtVmError::InvalidParameter);
        }
        vm.set_range(start, end, MEM_COMMIT, prot);
        if (prot & PAGE_GUARD) != 0 || (prot & 0xFF) == PAGE_NOACCESS {
            note_hpage_prot_change(start, end);
        }
        return Ok((addr, start, end - start));
    }
    Err(NtVmError::InvalidParameter)
}

/// Predict the guest bytes made inaccessible by a free operation for
/// validating the NT in/out buffers. This snapshot grants no authority:
/// virtual_free_detailed checks the live allocation again under its lock.
pub(crate) fn free_range(addr: usize, size: usize, ty: u32) -> Option<(usize, usize)> {
    let start = addr & !(PAGE - 1);
    let (base, allocation) = vm_lock().alloc_containing(start)?;
    if allocation.kind != MEM_PRIVATE {
        return None;
    }
    if ty == (MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) {
        return (allocation.placeholder == Placeholder::Replaced && addr == base && size == allocation.size)
            .then_some((addr, size));
    }
    if !matches!(ty, MEM_RELEASE | MEM_DECOMMIT) {
        return None;
    }
    if size == 0 {
        return (start == base).then_some((base, allocation.size));
    }
    let end = addr.checked_add(size)?.checked_next_multiple_of(PAGE)?;
    (end - base <= allocation.size).then_some((start, end - start))
}

/// Host-only identity for a private data reservation owned by an NT helper.
/// A guest may still release its mapping through VirtualFree. In that case
/// the token must never commit to, write to or free a subsequent occupant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuestReservation {
    base: usize,
    size: usize,
    generation: u64,
}

impl GuestReservation {
    pub(crate) fn generation(self) -> u64 {
        self.generation
    }

    pub(crate) fn base(self) -> usize {
        self.base
    }

    pub(crate) fn size(self) -> usize {
        self.size
    }

    /// Check ownership and protections under the same VM lock as the copy.
    pub(crate) fn read_prefix(self, dst: &mut [u8]) -> Option<()> {
        let vm = vm_lock();
        self.allocation(&vm)?;
        if !dst.is_empty() {
            check_private_span(&vm, self.base, dst.len(), false)?;
            unsafe { std::ptr::copy(self.base as *const u8, dst.as_mut_ptr(), dst.len()) };
        }
        Some(())
    }

    fn allocation(self, vm: &VmState) -> Option<Alloc> {
        let &view = vm.allocs.get(&self.base)?;
        (view.generation == self.generation && self.generation != 0
            && view.size == self.size && view.kind == MEM_PRIVATE
            && view.placeholder == Placeholder::Ordinary && !view.write_watch).then_some(view)
    }

    /// Commit only fresh guest pages. A caller that changed their state or
    /// released any part of the original reservation invalidates the request.
    pub(crate) unsafe fn commit(self, offset: usize, len: usize) -> Result<(), u32> {
        if len == 0 || (offset | len) & (PAGE - 1) != 0
            || offset.checked_add(len).is_none_or(|end| end > self.size)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let start = self.base + offset;
        let end = start + len;
        let mut vm = vm_lock();
        self.allocation(&vm).ok_or(err::ERROR_INVALID_ADDRESS)?;
        let mut at = start;
        while at < end {
            let (_, segment) = vm.segs.range(..=at).next_back().ok_or(err::ERROR_INVALID_ADDRESS)?;
            if at >= segment.end || segment.state != MEM_RESERVE {
                return Err(err::ERROR_INVALID_ADDRESS);
            }
            at = segment.end;
        }
        // Apply one host page at a time. On failure, only the prefix
        // already updated needs restoring from the old guest segments.
        at = start;
        while at < end {
            let host = at & !(HOST_PAGE - 1);
            let next = end.min(host + HOST_PAGE);
            if apply_range_host_prot(&vm, at, next, PAGE_READWRITE, false) != 0 {
                let mut status = err::ERROR_INVALID_PARAMETER;
                for hp in ((start & !(HOST_PAGE - 1))..host).step_by(HOST_PAGE) {
                    if vm.restore_host_page_prot(hp) != 0 {
                        status = err::ERROR_NOACCESS;
                    }
                }
                return Err(status);
            }
            at = next;
        }
        vm.set_range(start, end, MEM_COMMIT, PAGE_READWRITE);
        Ok(())
    }

    /// Run a short, non-allocating host copy with the mapping held stable.
    /// The closure must not call the guest or acquire additional locks.
    pub(crate) fn with_writable<R>(self, offset: usize, len: usize, action: impl FnOnce() -> R) -> Option<R> {
        if offset.checked_add(len)? > self.size {
            return None;
        }
        with_private_rw_owner(Some(self), &[(self.base + offset, len)], action)
    }

    /// Publish one private record without making the guest view writable.
    /// Pin the reservation through the copy and reject changed sibling pages.
    pub(crate) fn publish_readonly(self, offset: usize, record: &[u8]) -> bool {
        if record.is_empty() || offset.checked_add(record.len()).is_none_or(|n| n > self.size) {
            return false;
        }
        let address = self.base + offset;
        let page = address & !(HOST_PAGE - 1);
        let vm = vm_lock();
        self.can_protect_heap(&vm, page, HOST_PAGE, PAGE_READONLY)
            && unsafe { copy_into_restricted_hpage_via_alias(page, address - page, record).is_ok() }
    }

    pub(crate) fn matches_readonly(self, offset: usize, expected: &[u8]) -> bool {
        if expected.is_empty() || offset.checked_add(expected.len()).is_none_or(|n| n > self.size) {
            return false;
        }
        let address = self.base + offset;
        let page = address & !(HOST_PAGE - 1);
        let vm = vm_lock();
        expected.len() <= HOST_PAGE - (address - page)
            && self.can_protect_heap(&vm, page, HOST_PAGE, PAGE_READONLY)
            && unsafe { libc::memcmp(address as *const _, expected.as_ptr().cast(), expected.len()) == 0 }
    }

    fn can_protect_heap(self, vm: &VmState, start: usize, len: usize, from: u32) -> bool {
        let Some(end) = start.checked_add(len) else { return false };
        if len == 0 || (start | len) & (PAGE - 1) != 0 || start < self.base
            || end > self.base + self.size
        {
            return false;
        }
        if self.allocation(vm).is_none() {
            return false;
        }
        let mut at = start;
        while at < end {
            let Some((_, seg)) = vm.segs.range(..=at).next_back() else { return false };
            if seg.end <= at || seg.state != MEM_COMMIT || seg.prot != from {
                return false;
            }
            at = end.min(seg.end);
        }
        heap_siblings_safe(vm, start, end)
    }
}

/// Validate every reservation before changing any page. Keep VM ownership
/// pinned through rollback, including the partially applied final range.
pub(crate) unsafe fn protect_heap_ranges(
    ranges: &[(GuestReservation, usize, usize)],
    read_only: bool,
) -> bool {
    let (from, to) = if read_only {
        (PAGE_READWRITE, PAGE_READONLY)
    } else {
        (PAGE_READONLY, PAGE_READWRITE)
    };
    let mut vm = vm_lock();
    if !ranges.iter().all(|&(owner, base, len)| owner.can_protect_heap(&vm, base, len, from)) {
        return false;
    }
    for (i, &(_, start, len)) in ranges.iter().enumerate() {
        if apply_range_host_prot(&vm, start, start + len, to, false) != 0 {
            for &(_, base, size) in ranges[..=i].iter().rev() {
                if apply_range_host_prot(&vm, base, base + size, from, false) != 0 {
                    log::error!("RtlProtectHeap: could not restore host protection at {base:#x}");
                }
                vm.set_range(base, base + size, MEM_COMMIT, from);
            }
            return false;
        }
        // Later ranges may share a hardware page with this one.
        vm.set_range(start, start + len, MEM_COMMIT, to);
    }
    true
}

fn heap_siblings_safe(vm: &VmState, start: usize, end: usize) -> bool {
    let first = start & !(HOST_PAGE - 1);
    let Some(last) = end.checked_next_multiple_of(HOST_PAGE) else { return false };
    (first..start).chain(end..last).step_by(PAGE).all(|at| {
        vm.segs.range(..=at).next_back().is_none_or(|(_, seg)| {
            at >= seg.end || seg.state != MEM_COMMIT || !is_exec(seg.prot)
        })
    })
}

fn next_generation() -> Result<u64, u32> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(2))
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)
}

pub(crate) fn borrow_heap_range(start: usize, len: usize) -> Option<GuestReservation> {
    let mut vm = vm_lock();
    let (base, view) = vm.alloc_containing(start)?;
    let end = start.checked_add(len)?;
    if view.generation & 1 != 0 || view.kind != MEM_PRIVATE || view.write_watch
        || view.placeholder != Placeholder::Ordinary || view.prot != PAGE_READWRITE
        || end - base > view.size || !heap_siblings_safe(&vm, start, end)
    {
        return None;
    }
    let generation = if view.generation == 0 {
        let id = next_generation().ok()?.checked_add(1)?;
        vm.allocs.get_mut(&base)?.generation = id;
        id
    } else {
        view.generation
    };
    let token = GuestReservation { base, size: view.size, generation };
    drop(vm);
    token.with_writable(start - base, len, || token)
}

/// Reserve private, initially uncommitted data for a debug buffer.
/// Return Win32 errors just like virtual_alloc.
pub(crate) unsafe fn reserve_guest_owned(size: usize) -> Result<GuestReservation, u32> {
    if size == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let generation = next_generation()?;
    let requirements = MemAddressRequirements { alignment: GRANULARITY, ..Default::default() };
    let (_, base, size) = virtual_alloc_tagged(0, size, MEM_RESERVE, PAGE_READWRITE, requirements, generation)
        .map_err(NtVmError::to_win32)?;
    Ok(GuestReservation { base, size, generation })
}

/// Each translated-code heap block owns a complete mapping. The translator
/// tracks guest x86 bytes, while host_page_protection keeps the backing RW.
pub(crate) unsafe fn allocate_code_heap_block(size: usize) -> Result<GuestReservation, u32> {
    let generation = next_generation()?;
    let requirements = MemAddressRequirements { alignment: GRANULARITY, ..Default::default() };
    let size = size.checked_next_multiple_of(HOST_PAGE).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let (_, base, size) = virtual_alloc_tagged(
        0, size, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE, requirements, generation,
    ).map_err(NtVmError::to_win32)?;
    note_code_region(base, base + size);
    Ok(GuestReservation { base, size, generation })
}

pub(crate) unsafe fn release_guest_owned(token: GuestReservation) -> Result<(), u32> {
    if token.generation & 1 == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut vm = vm_lock();
    let allocation = token.allocation(&vm).ok_or(err::ERROR_INVALID_ADDRESS)?;
    release_private_view(&mut vm, token.base, allocation).map_err(NtVmError::to_win32)?;
    drop(vm);
    if allocation.is_code_heap() {
        note_code_region(token.base, token.base + token.size);
    }
    Ok(())
}

/// Called only after validating the full private extent while holding VM.
unsafe fn release_private_view(vm: &mut VmState, base: usize, view: Alloc) -> Result<(), NtVmError> {
    let end = base + view.size;
    vm.release_locks(base, end)?;
    if libc::munmap(base as *mut c_void, view.size) != 0 {
        return Err(NtVmError::UnableToFreeVm);
    }
    vm.allocs.remove(&base);
    vm.remove_range(base, end);
    vm.clear_tracking_in(base, end);
    Ok(())
}

unsafe fn virtual_free_detailed(addr: usize, size: usize, ty: u32) -> Result<(usize, usize), NtVmError> {
    if addr < PAGE || (!matches!(ty, MEM_RELEASE | MEM_DECOMMIT)
        && ty != (MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)
        && ty != (MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS))
    {
        return Err(NtVmError::InvalidParameter);
    }
    let mut vm = vm_lock();
    if vm.alloc_containing(addr).is_some_and(|(_, a)| a.is_code_heap()) {
        return Err(NtVmError::UnableToFreeVm);
    }
    if ty == (MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) {
        // A free region may be split at host-page boundaries. A private
        // replacement may only be restored in full in this implementation.
        if size == 0 {
            return Err(NtVmError::InvalidParameter);
        }
        let Some((b, a)) = vm.alloc_containing(addr) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        let Some(end) = addr.checked_add(size) else {
            return Err(NtVmError::InvalidParameter);
        };
        if end > b + a.size || a.placeholder == Placeholder::Ordinary {
            return Err(NtVmError::ConflictingAddresses);
        }
        if a.placeholder == Placeholder::Replaced {
            if addr != b || size != a.size || !addr.is_multiple_of(HOST_PAGE) {
                return Err(NtVmError::ConflictingAddresses);
            }
            vm.release_locks(addr, end)?;
            // We own this entire private extent and hold the VM lock. Reset
            // the anonymous backing so a later replacement sees zero pages.
            let p = libc::mmap(addr as *mut c_void, size, libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED, -1, 0);
            if p == libc::MAP_FAILED {
                return Err(NtVmError::NoMemory);
            }
            vm.clear_tracking_in(addr, end);
            vm.allocs.insert(addr, Alloc {
                prot: PAGE_NOACCESS, write_watch: false, placeholder: Placeholder::Free, ..a
            });
            vm.set_range(addr, end, MEM_RESERVE, 0);
            return Ok((addr, size));
        }
        if size == a.size || !addr.is_multiple_of(HOST_PAGE)
            || (end != b + a.size && !end.is_multiple_of(HOST_PAGE))
        {
            return Err(NtVmError::ConflictingAddresses);
        }
        vm.allocs.remove(&b);
        if addr > b {
            vm.allocs.insert(b, Alloc { size: addr - b, ..a });
        }
        vm.allocs.insert(addr, Alloc { size, ..a });
        if end < b + a.size {
            vm.allocs.insert(end, Alloc { size: (b + a.size) - end, ..a });
        }
        vm.split(addr);
        vm.split(end);
        return Ok((addr, size));
    }
    if ty & MEM_RELEASE != 0 && ty & MEM_COALESCE_PLACEHOLDERS != 0 {
        if size == 0 {
            return Err(NtVmError::InvalidParameter);
        }
        let Some(end) = addr.checked_add(size) else {
            return Err(NtVmError::InvalidParameter);
        };
        // Check the complete range before mutating any allocation record.
        // Never manufacture a reservation from a hole, a mapped view, a
        // replaced placeholder or a partial final allocation.
        let mut next = addr;
        let mut keys = Vec::new();
        for (&base, alloc) in vm.allocs.range(addr..end) {
            if base != next || alloc.placeholder != Placeholder::Free {
                return Err(NtVmError::ConflictingAddresses);
            }
            keys.push(base);
            next = base + alloc.size;
        }
        if keys.len() < 2 || next != end {
            return Err(NtVmError::ConflictingAddresses);
        }
        let first = vm.allocs[&addr];
        for k in keys {
            vm.allocs.remove(&k);
        }
        vm.allocs.insert(addr, Alloc { size, ..first });
        vm.set_range(addr, end, MEM_RESERVE, 0);
        return Ok((addr, size));
    }
    if ty & MEM_RELEASE != 0 {
        let start = addr & !(PAGE - 1);
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        if a.kind != MEM_PRIVATE {
            return Err(NtVmError::InvalidParameter);
        }
        if size == 0 {
            if start != b {
                return Err(NtVmError::FreeVmNotAtBase);
            }
            release_private_view(&mut vm, b, a)?;
            return Ok((b, a.size));
        }
        // mimalloc over-allocates with VirtualAlloc(MEM_RESERVE) and then trims
        // the unaligned head/tail with VirtualFree(ptr, trim_size, MEM_RELEASE)
        // before calling VirtualAlloc(aligned_ptr, seg_size, MEM_COMMIT).
        // Split the allocation record on page boundaries so the remaining middle stays valid.
        let Some(end) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
            return Err(NtVmError::UnableToFreeVm);
        };
        if start < b || end > b + a.size {
            return Err(NtVmError::UnableToFreeVm);
        }
        // Wine 12.0-rc2 ntdll/unix/virtual.c free_pages. A remaining
        // right-hand allocation must start on a host boundary. The left
        // allocation can keep a partial last host page. Passing an
        // unaligned start to munmap could destroy that live prefix.
        if (end != b + a.size && !end.is_multiple_of(HOST_PAGE))
            || (a.placeholder != Placeholder::Ordinary && !start.is_multiple_of(HOST_PAGE))
        {
            return Err(NtVmError::ConflictingAddresses);
        }
        let unmap = start.checked_next_multiple_of(HOST_PAGE).ok_or(NtVmError::UnableToFreeVm)?;
        vm.release_locks(start, end)?;
        if unmap < end && libc::munmap(unmap as *mut c_void, end - unmap) != 0 {
            return Err(NtVmError::UnableToFreeVm);
        }
        vm.allocs.remove(&b);
        if start > b {
            vm.allocs.insert(b, Alloc { size: start - b, ..a });
        }
        if end < b + a.size {
            vm.allocs.insert(end, Alloc { size: (b + a.size) - end, ..a });
        }
        vm.remove_range(start, end);
        vm.clear_tracking_in(start, end);
        if start < unmap {
            let hp = start & !(HOST_PAGE - 1);
            note_hpage_prot_change(hp, hp + HOST_PAGE);
            if vm.restore_host_page_prot(hp) != 0 {
                return Err(NtVmError::UnableToFreeVm);
            }
        }
        return Ok((start, end - start));
    }
    if ty & MEM_DECOMMIT != 0 {
        let start = addr & !(PAGE - 1);
        let Some((b, a)) = vm.alloc_containing(start) else {
            return Err(NtVmError::MemoryNotAllocated);
        };
        if a.kind != MEM_PRIVATE || a.placeholder == Placeholder::Free {
            return Err(NtVmError::UnableToFreeVm);
        }
        let end = if size == 0 {
            if start != b {
                return Err(NtVmError::FreeVmNotAtBase);
            }
            b + a.size
        } else {
            let Some(e) = addr.checked_add(size).and_then(|v| v.checked_add(PAGE - 1)).map(|v| v & !(PAGE - 1)) else {
                return Err(NtVmError::UnableToFreeVm);
            };
            if e > b + a.size {
                return Err(NtVmError::UnableToFreeVm);
            }
            e
        };
        // The full host pages can be returned to XNU immediately. Prepare
        // both edge aliases before changing any data. In particular never
        // open a guest page containing a guard, read-only or clean watched
        // sibling to zero the bytes being decommitted.
        let inner_start = start.checked_next_multiple_of(HOST_PAGE).ok_or(NtVmError::InvalidParameter)?;
        let inner_end = end & !(HOST_PAGE - 1);
        let mut edges = [None, None];
        for (slot, (lo, hi)) in edges.iter_mut().zip([
            (start, end.min(inner_start)),
            (inner_end.max(inner_start), end),
        ]) {
            if lo >= hi {
                continue;
            }
            // Already-reserved guest pages need no backing or clearing.
            if !(lo..hi).step_by(PAGE).any(|sub| {
                vm.segs.range(..=sub).next_back()
                    .is_some_and(|(_, seg)| sub < seg.end && seg.state == MEM_COMMIT)
            }) {
                continue;
            }
            let hp = lo & !(HOST_PAGE - 1);
            let alias = writable_hpage_alias(hp).map_err(|_| NtVmError::UnableToFreeVm)?;
            *slot = Some((hp, lo - hp, hi - lo, alias));
        }
        vm.release_locks(start, end)?;
        if inner_start < inner_end {
            // The private reservation and the VM lock prove ownership of
            // every replaced page. No partial host page reaches MAP_FIXED.
            let p = libc::mmap(
                inner_start as *mut c_void,
                inner_end - inner_start,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
                -1,
                0,
            );
            if p == libc::MAP_FAILED {
                return Err(NtVmError::InvalidParameter);
            }
        }
        for (_, offset, bytes, alias) in edges.iter().flatten() {
            std::ptr::write_bytes((alias.0 as *mut u8).add(*offset), 0, *bytes);
        }
        vm.set_range(start, end, MEM_RESERVE, 0);
        vm.clear_tracking_in(start, end);
        let mut restored = true;
        for (hp, _, _, alias) in edges.into_iter().flatten() {
            drop(alias);
            restored &= vm.restore_host_page_prot(hp) == 0;
            note_hpage_prot_change(hp, hp + HOST_PAGE);
        }
        if !restored {
            return Err(NtVmError::UnableToFreeVm);
        }
        let reported_size = if size == 0 { 0 } else { end - start };
        return Ok((start, reported_size));
    }
    Err(NtVmError::InvalidParameter)
}

pub unsafe fn virtual_free(addr: usize, size: usize, ty: u32) -> Result<(), u32> {
    virtual_free_detailed(addr, size, ty).map(|_| ()).map_err(NtVmError::to_win32)
}

pub(crate) unsafe fn nt_virtual_free(
    proc_: HANDLE,
    addr: usize,
    size: usize,
    ty: u32,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    let was_exec = query(addr).filter(|i| is_exec(i.protect)).map(|i| (i.base_address, i.region_size));
    let (out_base, out_size) = virtual_free_detailed(addr, size, ty)?;
    if let Some((b, s)) = was_exec {
        let end = if out_size == 0 { b + s } else { out_base.saturating_add(out_size) };
        note_code_region(out_base, end.max(out_base + PAGE));
    }
    Ok((out_base, out_size))
}

pub unsafe extern "win64" fn VirtualAlloc(addr: *mut c_void, size: usize, ty: u32, prot: u32) -> *mut c_void {
    // Placeholder flags are accepted only by the extended allocation entry points.
    if ty & (MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER) != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    match virtual_alloc(addr as usize, size, ty, prot) {
        Ok(p) => p as *mut c_void,
        Err(e) => {
            log::debug!("VirtualAlloc({addr:p}, 0x{size:x}, 0x{ty:x}, 0x{prot:x}) failed: {e}");
            crate::teb::set_last_error(e);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn VirtualAllocEx(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32, prot: u32) -> *mut c_void {
    if is_self_process_handle(proc_) {
        return VirtualAlloc(addr, size, ty, prot);
    }
    if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
        // Cross-process VM allocation requires Mach `task_for_pid` (blocked by macOS SIP/sandbox
        // without debugger entitlements). Matches Windows when the handle lacks PROCESS_VM_OPERATION.
        crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn VirtualAlloc2(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32, prot: u32, ext: *mut c_void, next: u32) -> *mut c_void {
    // Per Microsoft Learn (VirtualAlloc2): a NULL process handle targets the current process.
    if !proc_.is_null() && !is_self_process_handle(proc_) {
        if crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(proc_).is_some() {
            // Cross-process VM allocation is unsupported on macOS/iOS without debugger entitlements;
            // matches Windows when the handle lacks PROCESS_VM_OPERATION.
            crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
        } else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        }
        return std::ptr::null_mut();
    }
    match virtual_alloc_extended(addr as usize, size, ty, prot, ext, next) {
        Ok((result, _, _)) => result as *mut c_void,
        Err(e) => {
            log::debug!("VirtualAlloc2({addr:p}, 0x{size:x}, 0x{ty:x}, 0x{prot:x}) failed: {e:?}");
            crate::teb::set_last_error(e.to_win32());
            std::ptr::null_mut()
        }
    }
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c, Copyright 1997 Alexandre
// Julliard, LGPL-2.1-or-later. App allocations reject executable protection.
// On desktop, VirtualProtectFromApp shares VirtualProtect's policy, so the
// existing guest protection tracking and host W^X enforcement still apply.
pub unsafe extern "win64" fn VirtualAllocFromApp(
    addr: LPVOID, size: usize, ty: u32, prot: u32,
) -> LPVOID {
    if is_exec(prot) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    VirtualAlloc(addr, size, ty, prot)
}

pub unsafe extern "win64" fn VirtualAlloc2FromApp(
    process: HANDLE, addr: LPVOID, size: usize, ty: u32, prot: u32, ext: LPVOID, count: u32,
) -> LPVOID {
    if is_exec(prot) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    VirtualAlloc2(process, addr, size, ty, prot, ext, count)
}

pub unsafe extern "win64" fn VirtualProtectFromApp(
    addr: LPVOID, size: usize, prot: u32, old: *mut u32,
) -> BOOL {
    VirtualProtect(addr, size, prot, old)
}

pub unsafe extern "win64" fn VirtualAllocExNuma(
    process: HANDLE, addr: LPVOID, size: usize, ty: u32, prot: u32, _preferred_node: u32,
) -> LPVOID {
    // Node preference permits fallback. The entire guest is one unified node.
    VirtualAllocEx(process, addr, size, ty, prot)
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c (NtFlushVirtualMemory),
// Copyright 1997, 2002, 2020 Alexandre Julliard, LGPL-2.1-or-later.
// Callers validate the process. Only registered, shared file views can
// reach msync. The VM lock prevents unmapping while the syscall runs.
pub(crate) unsafe fn nt_flush_virtual_memory(address: *mut LPCVOID, size: *mut usize) -> NTSTATUS {
    use crate::ntdll::{
        STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
    };
    const STATUS_NOT_MAPPED_DATA: NTSTATUS = 0xc000_0088u32 as i32;
    const WORD: usize = std::mem::size_of::<usize>();
    let mut start = [0u8; WORD];
    let mut length = [0u8; WORD];
    let accessible = |p| guest_io_accessible(p, WORD, false) && guest_io_accessible(p, WORD, true);
    if !accessible(address as usize) || !accessible(size as usize)
        || read_guest_io_bytes(address.cast(), &mut start).is_err()
        || read_guest_io_bytes(size.cast(), &mut length).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let start = usize::from_ne_bytes(start);
    let len = usize::from_ne_bytes(length);
    let vm = vm_lock();
    let Some((base, view)) = vm.alloc_containing(start) else {
        return STATUS_INVALID_PARAMETER;
    };
    if len > view.size - (start - base) || view.placeholder == Placeholder::Free {
        return STATUS_INVALID_PARAMETER;
    }
    let cow = is_writecopy_prot(view.prot);
    let status = if view.kind != MEM_MAPPED || cow || view.is_readonly_batch_view() {
        STATUS_NOT_MAPPED_DATA
    } else {
        // FlushViewOfFile covers the entire byte range, including a final
        // page straddled by an unaligned start. Zero means through the view
        // end, never a full view length *beyond* an interior pointer.
        let host_start = start & !(HOST_PAGE - 1);
        let end = if len == 0 { base + view.size } else { start + len };
        let Some(host_end) = end.checked_next_multiple_of(HOST_PAGE) else {
            return STATUS_INVALID_PARAMETER;
        };
        if host_start < base {
            return STATUS_INVALID_PARAMETER;
        }
        if libc::msync(host_start as LPVOID, host_end - host_start, libc::MS_ASYNC) != 0 {
            // A real I/O error must not turn into Win32 success. Only the
            // no-shared-data status above is ignored by FlushViewOfFile.
            STATUS_UNSUCCESSFUL
        } else {
            STATUS_SUCCESS
        }
    };
    drop(vm);
    let rounded = start & !(PAGE - 1);
    if (len == 0 && write_guest_io_bytes(size.cast(), &view.size.to_ne_bytes()).is_err())
        || write_guest_io_bytes(address.cast(), &rounded.to_ne_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

// Parameter order and NTSTATUS handling follow Wine 12.0-rc2
// dlls/ntdll/unix/virtual.c and dlls/kernelbase/memory.c.
// Copyright 1997, 2002, 2020 Alexandre Julliard, LGPL-2.1-or-later.
impl VmState {
    fn watched_range(&self, start: usize, size: usize, reset: bool) -> Result<std::ops::Range<usize>, NTSTATUS> {
        use crate::ntdll::{STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED};
        let end = start.checked_add(size).ok_or(STATUS_INVALID_PARAMETER)?;
        let (base, alloc) = self.alloc_containing(start).ok_or(STATUS_INVALID_PARAMETER)?;
        if size == 0 || !alloc.write_watch || end - base > alloc.size {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let hstart = start & !(HOST_PAGE - 1);
        let hend = end.checked_next_multiple_of(HOST_PAGE).ok_or(STATUS_INVALID_PARAMETER)?;
        let start_page = start & !(PAGE - 1);
        let end_page = end.checked_next_multiple_of(PAGE).ok_or(STATUS_INVALID_PARAMETER)?;
        if reset && self.has_committed_sibling_outside(hstart, hend, start_page, end_page) {
            // Our write traps cover a whole host page. Resetting only one of
            // its guest subpages would lose writes on a committed sibling.
            return Err(STATUS_NOT_SUPPORTED);
        }
        Ok(hstart..hend)
    }

    unsafe fn clear_write_watch(&mut self, dirty: &[usize]) -> NTSTATUS {
        // Keep all dirty bits until every trap has been rearmed. On a
        // protection failure, restore the original writable-page policy.
        for (i, &hp) in dirty.iter().enumerate() {
            if !self.rearm_write_watch_host_page(hp) {
                for &previous in &dirty[..i] {
                    self.restore_host_page_prot(previous);
                }
                return crate::ntdll::STATUS_UNSUCCESSFUL;
            }
        }
        for &hp in dirty {
            self.write_watch_dirty.remove(&hp);
        }
        crate::ntdll::STATUS_SUCCESS
    }
}

fn write_watch_error(operation: &str, status: NTSTATUS) -> NTSTATUS {
    if status == crate::ntdll::STATUS_NOT_SUPPORTED {
        log::warn!(
            "{operation} cannot reset part of a {HOST_PAGE}-byte host page with live guest siblings"
        );
    }
    status
}

pub(crate) unsafe fn nt_get_write_watch(
    flags: u32, base: LPVOID, region_size: usize, addresses: *mut LPVOID,
    count: *mut usize, granularity: *mut u32,
) -> NTSTATUS {
    use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
    // A caller may put the output itself in a write-watched page. Validate
    // and stage all guest accesses outside VM to avoid a recursive fault.
    let mut capacity = [0u8; std::mem::size_of::<usize>()];
    if granularity.is_null() || !guest_io_accessible(count as usize, capacity.len(), false)
        || read_guest_io_bytes(count.cast(), &mut capacity).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let cap = usize::from_ne_bytes(capacity);
    if cap == 0 || region_size == 0 || flags & !WRITE_WATCH_FLAG_RESET != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if addresses.is_null()
        || !guest_io_accessible(count as usize, capacity.len(), true)
        || !guest_io_accessible(granularity as usize, std::mem::size_of::<u32>(), true)
    {
        return STATUS_ACCESS_VIOLATION;
    }

    let reset = flags & WRITE_WATCH_FLAG_RESET != 0;
    let mut checked = 0;
    let dirty = loop {
        let mut vm = vm_lock();
        let range = match vm.watched_range(base as usize, region_size, reset) {
            Ok(range) => range,
            Err(status) => {
                drop(vm);
                return write_watch_error("GetWriteWatch(WRITE_WATCH_FLAG_RESET)", status);
            }
        };
        let dirty: Vec<usize> = vm.write_watch_dirty.range(range).take(cap).copied().collect();
        if dirty.len() > checked {
            // Probe only the slots that would be written. If another page
            // becomes dirty during the probe, check the larger prefix too.
            checked = dirty.len();
            drop(vm);
            if !guest_io_accessible(addresses as usize, std::mem::size_of_val(&dirty[..]), true) {
                return STATUS_ACCESS_VIOLATION;
            }
            continue;
        }
        if reset {
            let status = vm.clear_write_watch(&dirty);
            if status != STATUS_SUCCESS {
                return status;
            }
        }
        break dirty;
    };
    // usize has the Win64 pointer width and no padding. Addresses and both
    // scalar outputs can be unaligned or share a restricted host page.
    let bytes = std::slice::from_raw_parts(dirty.as_ptr().cast::<u8>(), std::mem::size_of_val(&dirty[..]));
    if write_guest_io_bytes(addresses.cast(), bytes).is_err()
        || write_guest_io_bytes(count.cast(), &dirty.len().to_ne_bytes()).is_err()
        || write_guest_io_bytes(granularity.cast(), &(HOST_PAGE as u32).to_ne_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub(crate) unsafe fn nt_reset_write_watch(base: LPVOID, region_size: usize) -> NTSTATUS {
    let mut vm = vm_lock();
    let range = match vm.watched_range(base as usize, region_size, true) {
        Ok(range) => range,
        Err(status) => {
            drop(vm);
            return write_watch_error("ResetWriteWatch", status);
        }
    };
    let dirty: Vec<usize> = vm.write_watch_dirty.range(range).copied().collect();
    vm.clear_write_watch(&dirty)
}

pub unsafe extern "win64" fn GetWriteWatch(
    flags: u32,
    base: *mut c_void,
    region_size: usize,
    addresses: *mut *mut c_void,
    count: *mut usize,
    granularity: *mut u32,
) -> u32 {
    let status = nt_get_write_watch(flags, base, region_size, addresses, count, granularity);
    if memory_status(status) == FALSE { u32::MAX } else { 0 }
}

pub unsafe extern "win64" fn ResetWriteWatch(base: *mut c_void, region_size: usize) -> u32 {
    if memory_status(nt_reset_write_watch(base, region_size)) == FALSE { u32::MAX } else { 0 }
}

pub unsafe extern "win64" fn VirtualFree(addr: *mut c_void, size: usize, ty: u32) -> BOOL {
    let was_exec = query(addr as usize).filter(|i| is_exec(i.protect)).map(|i| (i.base_address, i.region_size));
    match virtual_free(addr as usize, size, ty) {
        Ok(()) => {
            if let Some((b, s)) = was_exec {
                let end = if size == 0 { b + s } else { (addr as usize + size + PAGE - 1) & !(PAGE - 1) };
                note_code_region(addr as usize & !(PAGE - 1), end.max(addr as usize + PAGE));
            }
            TRUE
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn VirtualFreeEx(proc_: HANDLE, addr: *mut c_void, size: usize, ty: u32) -> BOOL {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    VirtualFree(addr, size, ty)
}

fn memdiag() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("AW2_MEMDIAG").is_ok_and(|s| s.trim() == "1"))
}

fn memdiag_log(args: std::fmt::Arguments) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n <= 200 || n.is_power_of_two() {
        log::warn!("memdiag #{n}: {args}");
    }
}

static RECENT_HPAGE_PROT: [std::sync::atomic::AtomicUsize; 512] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 512];

fn note_hpage_prot_change(start: usize, end: usize) {
    let mut hp = start & !(HOST_PAGE - 1);
    let hend = (end + HOST_PAGE - 1) & !(HOST_PAGE - 1);
    while hp < hend {
        RECENT_HPAGE_PROT[(hp >> 14) & 511].store(hp, std::sync::atomic::Ordering::Release);
        hp += HOST_PAGE;
    }
}

/// True if `VirtualProtect` recently transitioned protection involving `PAGE_NOACCESS` /
/// `PAGE_GUARD` on the 16 KiB host page containing `hpage`.
pub fn hpage_had_prot_change(hpage: usize) -> bool {
    let aligned = hpage & !(HOST_PAGE - 1);
    RECENT_HPAGE_PROT[(aligned >> 14) & 511].load(std::sync::atomic::Ordering::Acquire) == aligned
}

/// Check an in/out scalar before changing protection. A logically writable
/// 4 KiB sibling in the same reservation can use the VM's staged copy path.
/// An untracked sibling has no such alias and needs to stay directly writable.
pub(crate) fn protect_output_accessible(
    output: usize, bytes: usize, address: usize, size: usize, new_prot: u32,
) -> bool {
    if !guest_io_accessible(output, bytes, true) {
        return false;
    }
    if bytes == 0 || size == 0 || (is_writable_prot(new_prot) && new_prot & PAGE_GUARD == 0) {
        return true;
    }
    // The protection operation itself diagnoses an overflowing input range.
    let Some(last) = address.checked_add(size - 1) else { return true };
    let output_last = output + (bytes - 1);
    let first_page = address & !(PAGE - 1);
    if output <= (last | (PAGE - 1)) && output_last >= first_page {
        return false;
    }
    let lo = output.max(address & !(HOST_PAGE - 1));
    let hi = output_last.min(last | (HOST_PAGE - 1));
    if lo > hi {
        return true;
    }
    vm_lock().alloc_containing(first_page)
        .is_some_and(|(base, view)| lo >= base && hi - base < view.size)
}

unsafe fn virtual_protect_detailed(
    addr: *mut c_void,
    size: usize,
    prot: u32,
    old: *mut u32,
) -> Result<(usize, usize), NtVmError> {
    if old.is_null() {
        return Err(NtVmError::AccessViolation);
    }
    if size == 0 {
        return Err(NtVmError::InvalidParameter);
    }
    if validate_page_prot(prot).is_err() {
        return Err(NtVmError::InvalidPageProtection);
    }
    let start = addr as usize & !(PAGE - 1);
    let Some(last) = (addr as usize).checked_add(size - 1).filter(|&v| v <= usize::MAX - HOST_PAGE) else {
        return Err(NtVmError::InvalidParameter);
    };
    let end = (last & !(PAGE - 1)) + PAGE;
    if !protect_output_accessible(old as usize, std::mem::size_of::<u32>(), addr as usize, size, prot) {
        return Err(NtVmError::AccessViolation);
    }
    let mut prev = query(start).map(|i| i.protect).unwrap_or(PAGE_READWRITE);
    if memdiag() && (prot | prev) & 0xF0 != 0 {
        memdiag_log(format_args!("VirtualProtect({addr:p}, {size:#x}, {prot:#x}) prev={prev:#x}"));
    }
    let mut deferred_noaccess_sibling = false;
    let mprotect_rc = {
        let mut vm = vm_lock();
        let tracked = vm.alloc_containing(start);
        if tracked.is_none() && (vm.owned_padding_end(start).is_some()
            || vm.allocs.range(start..end).next().is_some())
        {
            return Err(NtVmError::NotCommitted);
        }
        let write_watch = tracked.is_some_and(|(_, a)| a.write_watch);
        if let Some((base, alloc)) = tracked {
            let first = vm.segs.range(..=start).next_back().map(|(_, s)| s);
            if end > base + alloc.size
                || !first.is_some_and(|s| s.end > start && s.state == MEM_COMMIT)
                || vm.segs.range(start..end).any(|(_, s)| s.state != MEM_COMMIT)
            {
                return Err(NtVmError::NotCommitted);
            }
            if !alloc.permits_protection(prot) {
                return Err(NtVmError::InvalidPageProtection);
            }
            prev = first.unwrap().prot;
        }
        // On 16 KiB host pages (Apple Silicon), if a sub-host-page non-writable
        // VirtualProtect (e.g. PAGE_EXECUTE_READ after decrypting one 4 KiB page)
        // still shares its 16 KiB hardware page with another PAGE_NOACCESS / PAGE_GUARD
        // 4 KiB sub-page, keep the host page PROT_NONE until all sibling sub-pages are
        // unlocked so other threads cannot race into still-encrypted siblings.
        let is_writable = is_writable_prot(prot);
        if HOST_PAGE > PAGE && !is_writable && prot != PAGE_NOACCESS && (prot & PAGE_GUARD) == 0 && (end - start) < HOST_PAGE {
            let hbase = start & !(HOST_PAGE - 1);
            let mut sub = hbase;
            while sub < hbase + HOST_PAGE {
                if let Some((&_s, seg)) = vm.segs.range(..=sub).next_back() {
                    if !(start..end).contains(&sub) && sub < seg.end && seg.state == MEM_COMMIT && (seg.prot == PAGE_NOACCESS || (seg.prot & PAGE_GUARD) != 0) {
                        deferred_noaccess_sibling = true;
                        break;
                    }
                }
                sub += PAGE;
            }
        }
        if prev == PAGE_NOACCESS
            || (prev & PAGE_GUARD) != 0
            || prot == PAGE_NOACCESS
            || (prot & PAGE_GUARD) != 0
            || deferred_noaccess_sibling
        {
            note_hpage_prot_change(start, end);
        }
        if tracked.is_none() {
            HAS_PROTECTED_HOST_MALLOC_PAGES.store(true, std::sync::atomic::Ordering::Release);
        } else if tracked.is_some_and(|(_, a)| a.kind == MEM_IMAGE)
            && ((prot & 0xFF) == PAGE_NOACCESS
                || (prot & PAGE_GUARD) != 0
                || deferred_noaccess_sibling)
        {
            HAS_NOACCESS_IN_IMAGE.store(true, std::sync::atomic::Ordering::Release);
        }
        // Keep `host_mprotect` serialized under `VM` so concurrent VirtualProtect calls
        // on sibling 4 KiB sub-pages within one 16 KiB host page cannot apply out of order.
        let rc = if deferred_noaccess_sibling {
            host_mprotect(start, end - start, libc::PROT_NONE)
        } else {
            apply_range_host_prot(&vm, start, end, prot, write_watch)
        };
        if rc == 0 && tracked.is_some() {
            vm.set_range(start, end, MEM_COMMIT, prot);
        }
        rc
    };
    if mprotect_rc != 0 {
        return Err(NtVmError::ConflictingAddresses);
    }
    let previous = if prev == 0 { PAGE_NOACCESS } else { prev };
    // Never fault while holding VM. The caller's output can share the
    // newly protected host page or live inside a write-watched region.
    let copied = write_guest_io_bytes(old.cast(), &previous.to_ne_bytes());
    if is_exec(prot) || is_exec(prev) {
        note_code_region(start, end);
    }
    copied.map_err(|_| NtVmError::AccessViolation)?;
    Ok((start, end - start))
}

pub(crate) unsafe fn nt_virtual_protect(
    proc_: HANDLE,
    addr: *mut c_void,
    size: usize,
    prot: u32,
    old: *mut u32,
) -> Result<(usize, usize), NtVmError> {
    check_vm_process_handle(proc_)?;
    virtual_protect_detailed(addr, size, prot, old)
}

pub unsafe extern "win64" fn VirtualProtect(addr: *mut c_void, size: usize, prot: u32, old: *mut u32) -> BOOL {
    // A null old-protection pointer is ERROR_NOACCESS, like other bad
    // outputs (Wine 12.0-rc2 dlls/kernel32/tests/virtual.c).
    match virtual_protect_detailed(addr, size, prot, old) {
        Ok(_) => TRUE,
        Err(e) => {
            crate::teb::set_last_error(e.to_win32());
            FALSE
        }
    }
}

/// Ensure the 16 KiB host page containing `addr` has at least `PROT_READ`
/// (fallback when a sibling 4 KiB sub-page is permanently `PAGE_NOACCESS`).
pub unsafe fn ensure_host_page_readable(addr: usize) {
    HAS_PROTECTED_HOST_MALLOC_PAGES.store(true, std::sync::atomic::Ordering::Release);
    let _ = host_mprotect(addr, PAGE, libc::PROT_READ);
}

/// Hold the lifetime of caller-owned, directly readable and writable
/// private data during a short host-side copy. The action must not call
/// guest code, allocate, access the VM registry or acquire another lock.
pub(crate) fn with_private_rw_ranges<R>(
    ranges: &[(usize, usize)],
    action: impl FnOnce() -> R,
) -> Option<R> {
    with_private_rw_owner(None, ranges, action)
}

fn with_private_rw_owner<R>(
    owner: Option<GuestReservation>,
    ranges: &[(usize, usize)],
    action: impl FnOnce() -> R,
) -> Option<R> {
    if ranges.is_empty() {
        return None;
    }
    let vm = vm_lock();
    if let Some(token) = owner {
        token.allocation(&vm)?;
    }
    for &(start, len) in ranges {
        check_private_span(&vm, start, len, true)?;
    }
    let result = action();
    drop(vm);
    Some(result)
}

fn check_private_span(vm: &VmState, start: usize, len: usize, write: bool) -> Option<()> {
    let end = start.checked_add(len)?;
    if start == 0 || len == 0 || end > isize::MAX as usize {
        return None;
    }
    let (base, allocation) = vm.alloc_containing(start)?;
    if allocation.kind != MEM_PRIVATE || allocation.placeholder != Placeholder::Ordinary
        || allocation.prot != PAGE_READWRITE || allocation.write_watch
        || end - base > allocation.size
    {
        return None;
    }
    let mut at = start;
    while at < end {
        let (_, seg) = vm.segs.range(..=at).next_back()?;
        if at >= seg.end || seg.state != MEM_COMMIT
            || !(seg.prot == PAGE_READWRITE || (!write && seg.prot == PAGE_READONLY))
        {
            return None;
        }
        at = end.min(seg.end);
    }
    let mut at = start;
    while at < end {
        let mut next = end.min(accessible_host_end(at, false)?);
        if write {
            next = next.min(accessible_host_end(at, true)?);
        }
        if next <= at {
            return None;
        }
        at = next;
    }
    Some(())
}

/// Pin all heap mappings together, including both ends of a moving realloc.
/// The action must only access the validated memory and cannot take locks.
pub(crate) fn with_heap_spans<R>(
    spans: &[(GuestReservation, usize, usize, bool)],
    action: impl FnOnce() -> R,
) -> Option<R> {
    let vm = vm_lock();
    for &(token, start, len, write) in spans {
        let allocation = token.allocation(&vm)?;
        if len == 0 || start.checked_sub(token.base)?.checked_add(len)? > token.size {
            return None;
        }
        // A code-heap reservation is committed in full, never borrowed, and
        // cannot be changed by guest VM calls. It has no host-page siblings.
        if allocation.is_code_heap() {
            let mut at = start;
            while at < start + len {
                let (_, segment) = vm.segs.range(..=at).next_back()?;
                if segment.end <= at || segment.state != MEM_COMMIT || segment.prot != PAGE_EXECUTE_READWRITE {
                    return None;
                }
                let next = segment.end.min(accessible_host_end(at, write)?);
                if next <= at {
                    return None;
                }
                at = next;
            }
            continue;
        }
        if write && !heap_siblings_safe(&vm, start & !(PAGE - 1), (start + len).checked_next_multiple_of(PAGE)?) {
            return None;
        }
        check_private_span(&vm, start, len, write)?;
    }
    Some(action())
}

/// Run `f` while holding the global `VM` mutex so concurrent `VirtualProtect` /
/// `VirtualAlloc` / `VirtualFree` / `consume_guard_page` calls cannot race with
/// temporary host-page freezing during cross-page atomic emulation.
pub unsafe fn with_vm_lock<R>(f: impl FnOnce() -> R) -> R {
    let _vm = vm_lock();
    f()
}

pub unsafe extern "win64" fn VirtualProtectEx(proc_: HANDLE, addr: *mut c_void, size: usize, prot: u32, old: *mut u32) -> BOOL {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    VirtualProtect(addr, size, prot, old)
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct MemoryBasicInformation {
    pub base_address: usize,
    pub allocation_base: usize,
    pub allocation_protect: u32,
    pub partition_id: u16,
    pub _pad: u16,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub ty: u32,
    pub _pad2: u32,
}

impl MemoryBasicInformation {
    // The protection of each guest page comes from its first byte. A PE
    // section boundary may be unaligned or carry no whole page of its own.
    fn registered(base: usize, view: Alloc, start: usize, seg: Seg) -> Option<Self> {
        let page = start.checked_next_multiple_of(PAGE)?;
        let end = seg.end.min(base.checked_add(view.size)?).checked_next_multiple_of(PAGE)?;
        if page >= end {
            return None;
        }
        Some(Self {
            base_address: page,
            allocation_base: base,
            allocation_protect: view.prot,
            partition_id: 0,
            _pad: 0,
            region_size: end - page,
            state: seg.state,
            protect: if seg.state == MEM_COMMIT { seg.prot } else { 0 },
            ty: view.kind,
            _pad2: 0,
        })
    }

    fn merge_adjacent(&mut self, next: Self) -> bool {
        if self.allocation_base != next.allocation_base
            || self.state != next.state
            || self.protect != next.protect
            || self.base_address + self.region_size != next.base_address
        {
            return false;
        }
        self.region_size += next.region_size;
        true
    }
}

/// Snapshot recorded guest metadata in one pass. No access to the underlying
/// pages, loader state, thread stacks or fallback Mach regions is needed.
pub(super) fn snapshot_guest_regions() -> Vec<MemoryBasicInformation> {
    let vm = vm_lock();
    let mut regions = Vec::<MemoryBasicInformation>::with_capacity(vm.segs.len());
    for (&start, &seg) in &vm.segs {
        let Some((base, view)) = vm.alloc_containing(start) else { continue };
        let Some(next) = MemoryBasicInformation::registered(base, view, start, seg) else { continue };
        if !regions.last_mut().is_some_and(|last| last.merge_adjacent(next)) {
            regions.push(next);
        }
    }
    regions
}

/// Snapshot both mapping identities under the same registry lock. Unlike
/// VirtualQuery, do not fall back to host mappings or read any guest bytes.
/// Private reservations remain distinguishable from unknown addresses.
pub(crate) fn registered_view_pair(first: usize, second: usize) -> [Option<(usize, u32)>; 2] {
    let vm = vm_lock();
    [first, second].map(|addr| vm.alloc_containing(addr).map(|(base, view)| (base, view.kind)))
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c (fill_working_set_info),
// Copyright 1997, 2002, 2020 Alexandre Julliard, and include/psapi.h,
// Copyright 1998 Patrik Stridvall. SPDX-License-Identifier: LGPL-2.1-or-later
/// Return a PSAPI_WORKING_SET_EX_BLOCK for a registered guest view. Querying
/// residency must neither fault the page in nor consume a guest guard.
pub(super) fn working_set_attributes(addr: usize) -> usize {
    // One host page can cover several independently protected guest pages.
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    let Some((base, allocation)) = vm.alloc_containing(page) else {
        return 0;
    };
    let Some((_, segment)) = vm.segs.range(base..=page).next_back() else {
        return 0;
    };
    if page >= segment.end || segment.state != MEM_COMMIT {
        return 0;
    }
    let host = (page & !(HOST_PAGE - 1)) as *const c_void;
    let mut status = 0;
    // One byte of address space asks for exactly one residency byte.
    if unsafe { libc::mincore(host, 1, &mut status) } != 0 {
        return 0;
    }
    let flags = working_set_flags(allocation.kind, segment.prot, status as u8);
    if flags & 1 != 0 { flags | vm.locked_flag(page) } else { flags }
}

fn working_set_flags(kind: u32, prot: u32, status: u8) -> usize {
    const SHARED: usize = 1 << 15;
    // Registered PE sections are guest image views even when the loader has
    // materialized them in anonymous host storage. A private COW copy loses
    // the shared bit. Invalid pages can still identify a shareable view.
    let shared = status & MINCORE_COPIED == 0
        && (kind == MEM_IMAGE
            || (kind == MEM_MAPPED && status & MINCORE_ANONYMOUS == 0));
    if status & MINCORE_INCORE == 0
        || prot & PAGE_GUARD != 0
        || matches!(prot & 0xff, 0 | PAGE_NOACCESS)
    {
        return if shared { SHARED } else { 0 };
    }
    // The runtime accounts for one local guest process. Host VM reference
    // counts include file objects and multiple views of the very same page.
    let sharing = if shared { SHARED | (1 << 1) } else { 0 };
    1 | sharing | (((prot & 0x7ff) as usize) << 4)
}

/// Visit resident pages of registered guest mappings in address order.
/// The callback receives a guest page and its PSAPI_WORKING_SET_EX_BLOCK.
/// It runs under VM and must not access guest memory or acquire other runtime
/// locks. PE metadata is already recorded in VM. No loader lock is needed.
pub(super) fn visit_working_set(mut visit: impl FnMut(usize, usize)) -> Result<(), NTSTATUS> {
    use crate::ntdll::STATUS_UNSUCCESSFUL;
    const BATCH: usize = 1024 * 1024;
    let mut states = [0 as libc::c_char; BATCH / PAGE];
    let vm = vm_lock();
    for (&start, seg) in &vm.segs {
        if seg.state != MEM_COMMIT || start >= seg.end
            || seg.prot & PAGE_GUARD != 0 || matches!(seg.prot & 0xff, 0 | PAGE_NOACCESS)
        {
            continue;
        }
        let Some((base, view)) = vm.alloc_containing(start) else { continue };
        if !matches!(view.kind, MEM_PRIVATE | MEM_IMAGE | MEM_MAPPED) {
            continue;
        }
        // A PE section can start between guest page boundaries. Classify
        // each page by the protection covering its first byte, exactly once.
        let first = start.checked_next_multiple_of(PAGE).ok_or(STATUS_UNSUCCESSFUL)?;
        let end = seg.end.min(base.checked_add(view.size).ok_or(STATUS_UNSUCCESSFUL)?);
        if first >= end {
            continue;
        }
        let mut host = first & !(HOST_PAGE - 1);
        while host < end {
            let bytes = (end - host).min(BATCH);
            if unsafe { libc::mincore(host as LPCVOID, bytes, states.as_mut_ptr()) } != 0 {
                return Err(STATUS_UNSUCCESSFUL);
            }
            for (i, &status) in states[..bytes.div_ceil(HOST_PAGE)].iter().enumerate() {
                let flags = working_set_flags(view.kind, seg.prot, status as u8);
                if flags & 1 != 0 {
                    let page = host + i * HOST_PAGE;
                    let limit = end.min(page.saturating_add(HOST_PAGE));
                    for guest in (first.max(page)..limit).step_by(PAGE) {
                        visit(guest, flags | vm.locked_flag(guest));
                    }
                }
            }
            host += bytes;
        }
    }
    Ok(())
}

pub fn query(addr: usize) -> Option<MemoryBasicInformation> {
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    if let Some((base, view)) = vm.alloc_containing(page) {
        let (_, &seg) = vm.segs.range(base..=page).next_back()?;
        let mut info = MemoryBasicInformation::registered(base, view, page, seg)?;
        let limit = base.checked_add(view.size)?;
        for (&start, &next) in vm.segs.range(seg.end.min(limit)..limit) {
            if let Some(next) = MemoryBasicInformation::registered(base, view, start, next) {
                if !info.merge_adjacent(next) {
                    break;
                }
            }
        }
        return Some(info);
    }
    if let Some(end) = vm.owned_padding_end(page) {
        return Some(MemoryBasicInformation {
            base_address: page,
            region_size: end - page,
            state: MEM_FREE,
            protect: PAGE_NOACCESS,
            ..Default::default()
        });
    }
    drop(vm);
    // Thread stacks: report the whole stack as one committed region.
    for t in crate::thread::all_tebs().into_iter().chain(std::iter::once(crate::teb::current_raw())) {
        if t.is_null() {
            continue;
        }
        let (lo, hi): (usize, usize) = unsafe {
            (crate::teb::field(t, crate::teb::off::DEALLOCATION_STACK), crate::teb::field(t, crate::teb::off::STACK_BASE))
        };
        if page >= lo && page < hi {
            return Some(MemoryBasicInformation {
                base_address: page,
                allocation_base: lo,
                allocation_protect: PAGE_READWRITE,
                partition_id: 0,
                _pad: 0,
                region_size: hi - page,
                state: MEM_COMMIT,
                protect: PAGE_READWRITE,
                ty: MEM_PRIVATE,
                _pad2: 0,
            });
        }
    }
    host_query(page)
}

#[repr(C, packed(4))]
struct VmRegionBasicInfo64 {
    protection: i32,
    max_protection: i32,
    inheritance: u32,
    shared: u32,
    reserved: u32,
    offset: u64,
    behavior: i32,
    user_wired_count: u16,
}
const VM_REGION_BASIC_INFO_64: i32 = 9;
extern "C" {
    fn mach_vm_region(
        task: libc::mach_port_t,
        address: *mut u64,
        size: *mut u64,
        flavor: i32,
        info: *mut i32,
        count: *mut u32,
        object_name: *mut libc::mach_port_t,
    ) -> i32;
}

/// Fallback for host-owned memory (malloc heap, host libraries): ask Mach.
fn host_query(page: usize) -> Option<MemoryBasicInformation> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
    }
    unsafe {
        let mut address: u64 = page as u64;
        let mut size: u64 = 0;
        let mut info: VmRegionBasicInfo64 = std::mem::zeroed();
        let mut count = (std::mem::size_of::<VmRegionBasicInfo64>() / 4) as u32;
        let mut obj: libc::mach_port_t = 0;
        let task = mach_task_self_;
        let rc = mach_vm_region(
            task,
            &mut address,
            &mut size,
            VM_REGION_BASIC_INFO_64,
            &mut info as *mut _ as *mut i32,
            &mut count,
            &mut obj,
        );
        if rc != 0 {
            return None;
        }
        // The returned object name, when present, is a send right.
        if obj != 0 && obj != u32::MAX {
            let _ = mach_port_deallocate(task, obj);
        }
        if address as usize > page {
            // Free gap before the next region.
            return Some(MemoryBasicInformation {
                base_address: page,
                allocation_base: 0,
                allocation_protect: 0,
                partition_id: 0,
                _pad: 0,
                region_size: address as usize - page,
                state: MEM_FREE,
                protect: PAGE_NOACCESS,
                ty: 0,
                _pad2: 0,
            });
        }
        let p = info.protection;
        let prot = match (p & 1 != 0, p & 2 != 0, p & 4 != 0) {
            (_, _, true) if p & 2 != 0 => PAGE_EXECUTE_READWRITE,
            (_, _, true) => PAGE_EXECUTE_READ,
            (_, true, _) => PAGE_READWRITE,
            (true, _, _) => PAGE_READONLY,
            _ => PAGE_NOACCESS,
        };
        Some(MemoryBasicInformation {
            base_address: page,
            allocation_base: address as usize,
            allocation_protect: prot,
            partition_id: 0,
            _pad: 0,
            region_size: (address + size) as usize - page,
            state: MEM_COMMIT,
            protect: prot,
            ty: MEM_PRIVATE,
            _pad2: 0,
        })
    }
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c and dlls/ntdll/unix/virtual.c
// (get_memory_region_info), Copyright 1997, 2002, 2020 Alexandre Julliard,
// LGPL-2.1-or-later. The Win32 structure is the 32-byte prefix of the native
// 48-byte MEMORY_REGION_INFORMATION. Win7 callers also pass the 24-byte prefix.
#[repr(C)]
struct RegionInfo {
    base: usize,
    protection: u32,
    flags: u32,
    size: usize,
    commit: usize,
}

fn region_information(addr: usize) -> Option<RegionInfo> {
    let page = addr & !(PAGE - 1);
    let vm = vm_lock();
    if let Some((base, allocation)) = vm.alloc_containing(page) {
        let end = base.checked_add(allocation.size)?;
        // A mapped view charges private commit only for copy-on-write pages.
        // Protection changes inside a reservation do not split the region.
        let mut commit = 0;
        for (&start, seg) in vm.segs.range(base..end) {
            if seg.state == MEM_COMMIT
                && (allocation.kind == MEM_PRIVATE
                    || matches!(seg.prot & 0xff, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY))
            {
                commit += seg.end.min(end).saturating_sub(start);
            }
        }
        return Some(RegionInfo {
            base,
            protection: allocation.prot,
            // Wine ntdll/tests/virtual.c expects zero RegionType bits for
            // private reservations and pagefile mappings.
            flags: 0,
            size: allocation.size.checked_next_multiple_of(PAGE)?,
            commit: commit.checked_next_multiple_of(PAGE)?,
        });
    }
    drop(vm);
    // Use the same stack and host-heap boundaries as VirtualQuery.
    let info = query(page)?;
    if info.state == MEM_FREE || info.allocation_base == 0 {
        return None;
    }
    let size = info
        .base_address
        .checked_sub(info.allocation_base)?
        .checked_add(info.region_size)?;
    Some(RegionInfo {
        base: info.allocation_base,
        protection: info.allocation_protect,
        flags: 0,
        size,
        commit: if info.state == MEM_COMMIT { size } else { 0 },
    })
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c (get_memory_image_info),
// Copyright 1997, 2002, 2020 Alexandre Julliard, LGPL-2.1-or-later.
fn image_information(addr: usize) -> Option<[usize; 3]> {
    let page = addr & !(PAGE - 1);
    let allocation = vm_lock().alloc_containing(page);
    if let Some((base, view)) = allocation {
        // Use only guest MEM_IMAGE registrations. They describe full
        // images and carry no verified signing level. Other allocations,
        // including reservations, have an empty image record.
        return Some(if view.kind == MEM_IMAGE {
            [base, view.size, 0]
        } else {
            [0; 3]
        });
    }
    // Stack and heap storage can be addressable without an image record.
    // Never interpret bytes at a caller-supplied address as a PE header.
    let info = query(page)?;
    (info.state != MEM_FREE && info.allocation_base != 0).then_some([0; 3])
}

/// Shared Win64 MemoryRegionInformation and MemoryImageInformation queries.
/// Both callers validate current-process handles before entering this helper.
pub(crate) unsafe fn query_virtual_memory_details(
    addr: LPCVOID, class: u32, out: LPVOID, len: usize, returned: *mut usize,
) -> NTSTATUS {
    use crate::ntdll::{
        STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_ADDRESS,
        STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
    };
    const PREFIX: usize = 24;
    const REGION_SIZE: usize = 48;
    const _: () = assert!(std::mem::size_of::<RegionInfo>() == 32);
    const _: () = assert!(std::mem::size_of::<[usize; 3]>() == PREFIX);
    let count = match class {
        3 if len >= 32 => 32,
        3 | 6 => PREFIX,
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if len < PREFIX {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !guest_io_accessible(out as usize, count, true)
        || (!returned.is_null() && !guest_io_accessible(returned as usize, std::mem::size_of::<usize>(), true))
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let result_len = if class == 3 {
        if addr as usize > MAX_USER {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(region) = region_information(addr as usize) else {
            return STATUS_INVALID_ADDRESS;
        };
        // The supported Win64 prefixes have no implicit padding.
        let data = std::slice::from_raw_parts(std::ptr::addr_of!(region).cast::<u8>(), count);
        if write_guest_io_bytes(out.cast(), data).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
        // Wine leaves PartitionId and NodePreference untouched and reports
        // the native size even for the older Win32-compatible prefixes.
        REGION_SIZE
    } else {
        let image = if addr as usize > MAX_USER { None } else { image_information(addr as usize) };
        // This class clears the result even on STATUS_INVALID_ADDRESS.
        let record = image.unwrap_or([0; 3]);
        let data = std::slice::from_raw_parts(record.as_ptr().cast::<u8>(), PREFIX);
        if write_guest_io_bytes(out.cast(), data).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
        if image.is_none() {
            return STATUS_INVALID_ADDRESS;
        }
        PREFIX
    };
    if !returned.is_null() && write_guest_io_bytes(returned.cast(), &result_len.to_ne_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn QueryVirtualMemoryInformation(
    process: HANDLE,
    addr: *const c_void,
    class: u32,
    out: LPVOID,
    len: usize,
    returned: *mut usize,
) -> BOOL {
    if class != 0 {
        return FALSE;
    } // MemoryRegionInfo is the only supported class.
    if len < 24 {
        crate::teb::set_last_error(err::ERROR_BAD_LENGTH);
        return FALSE;
    }
    if let Err(e) = check_vm_process_handle(process) {
        crate::teb::set_last_error(e.to_win32());
        return FALSE;
    }
    memory_status(query_virtual_memory_details(addr, 3, out, len, returned))
}

pub unsafe extern "win64" fn VirtualQuery(addr: *const c_void, out: *mut MemoryBasicInformation, len: usize) -> usize {
    const SIZE: usize = std::mem::size_of::<MemoryBasicInformation>();
    if out.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if len < SIZE {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !guest_io_accessible(out as usize, SIZE, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    match query(addr as usize) {
        Some(i) => {
            // Both Win64 padding fields in MemoryBasicInformation are
            // explicit and initialized, so all 48 bytes can be staged.
            let data = std::slice::from_raw_parts(std::ptr::addr_of!(i).cast::<u8>(), SIZE);
            if write_guest_io_bytes(out.cast(), data).is_err() {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            SIZE
        }
        None => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub unsafe extern "win64" fn VirtualQueryEx(proc_: HANDLE, addr: *const c_void, out: *mut MemoryBasicInformation, len: usize) -> usize {
    if let Err(e) = check_vm_process_handle(proc_) {
        crate::teb::set_last_error(e.to_win32());
        return 0;
    }
    VirtualQuery(addr, out, len)
}

fn is_self_process_handle(h: HANDLE) -> bool {
    h == crate::handles::CURRENT_PROCESS
        || crate::handles::get_as::<crate::kernel32::process::ProcessObj>(h).is_some()
}

pub unsafe extern "win64" fn ReadProcessMemory(
    proc_: HANDLE,
    base_addr: *const c_void,
    buf: *mut c_void,
    size: usize,
    bytes_read: *mut usize,
) -> BOOL {
    if let Some(status) = crate::ntdll::passive582::read_snapshot(proc_, base_addr as usize, buf, size, bytes_read) {
        if status == 0 { return TRUE; }
        return super::guest::fail(crate::ntdll::RtlNtStatusToDosError(status));
    }
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, 0);
    }
    if !is_self_process_handle(proc_) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if buf.is_null() && size > 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if size == 0 {
        return TRUE;
    }
    let addr = base_addr as usize;
    // Handle KUSER_SHARED_DATA shadow page reads on Apple Silicon.
    const KUSER_BASE: usize = 0x7FFE_0000;
    const KUSER_END: usize = 0x7FFE_1000;
    if addr >= KUSER_BASE && addr.saturating_add(size) <= KUSER_END {
        let shadow = crate::teb::kuser_shadow_page();
        std::ptr::copy_nonoverlapping(shadow.add(addr - KUSER_BASE), buf as *mut u8, size);
        if !bytes_read.is_null() {
            std::ptr::write_unaligned(bytes_read, size);
        }
        return TRUE;
    }
    extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_read_overwrite(task: u32, addr: u64, size: u64, data: u64, outsize: *mut u64) -> i32;
    }
    let mut got: u64 = 0;
    let kr = mach_vm_read_overwrite(mach_task_self_, addr as u64, size as u64, buf as u64, &mut got);
    if kr != 0 {
        crate::teb::set_last_error(err::ERROR_PARTIAL_COPY);
        return FALSE;
    }
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, got as usize);
    }
    TRUE
}

pub unsafe extern "win64" fn WriteProcessMemory(
    proc_: HANDLE,
    base_addr: *mut c_void,
    buf: *const c_void,
    size: usize,
    bytes_written: *mut usize,
) -> BOOL {
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, 0);
    }
    if !is_self_process_handle(proc_) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if (base_addr.is_null() || buf.is_null()) && size > 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if size == 0 {
        return TRUE;
    }
    std::ptr::copy_nonoverlapping(buf as *const u8, base_addr as *mut u8, size);
    let _ = FlushInstructionCache(proc_, base_addr, size);
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, size);
    }
    TRUE
}

// Wine 12.0-rc2 dlls/ntdll/unix/virtual.c (NtLockVirtualMemory and
// NtUnlockVirtualMemory), Copyright 1997, 2002, 2020 Alexandre Julliard.
// LGPL-2.1-or-later. Only process-local guest-private memory is eligible.
// Darwin controls the resource limit. Never raise it or change protection.
const STATUS_NOT_LOCKED: NTSTATUS = 0xc000_002au32 as i32;

impl VmState {
    fn has_lock(&self, start: usize, end: usize) -> bool {
        start < end && self.locked.range(..end).next_back().is_some_and(|(_, &right)| start < right)
    }

    fn locked_flag(&self, page: usize) -> usize {
        // PSAPI_WORKING_SET_EX_BLOCK.Locked applies to the guest page.
        if !self.locked.is_empty() && self.has_lock(page, page + PAGE) { 1 << 22 } else { 0 }
    }

    // Return the gaps in the host-page coverage of our guest lock
    // intervals, in descending order. The work depends on prior locks,
    // never on the number of pages in an untrusted input range.
    fn unlocked_hosts(&self, first: usize, end: usize) -> Vec<(usize, usize)> {
        let mut gaps = Vec::new();
        let mut next = end;
        for (&left, &right) in self.locked.range(..end).rev() {
            if right <= first {
                break;
            }
            let covered_end = right.next_multiple_of(HOST_PAGE);
            if covered_end < next {
                gaps.push((covered_end, next));
            }
            next = next.min(left & !(HOST_PAGE - 1));
            if next <= first {
                break;
            }
        }
        if first < next {
            gaps.push((first, next));
        }
        gaps
    }

    unsafe fn lock_private_pages(&mut self, start: usize, end: usize) -> Result<(), NTSTATUS> {
        let first = start & !(HOST_PAGE - 1);
        let last = end.next_multiple_of(HOST_PAGE);
        let gaps = self.unlocked_hosts(first, last);
        for (i, &(lo, hi)) in gaps.iter().enumerate() {
            if libc::mlock(lo as LPCVOID, hi - lo) != 0 {
                // Roll back only the spans acquired by this call. If a
                // rollback fails, keep ownership for a later release.
                for &(a, b) in &gaps[..i] {
                    if libc::munlock(a as LPCVOID, b - a) != 0 {
                        Self::insert_interval(&mut self.locked, a.max(start), b.min(end));
                    }
                }
                return Err(crate::ntdll::STATUS_ACCESS_DENIED);
            }
        }
        Self::insert_interval(&mut self.locked, start, end);
        Ok(())
    }

    unsafe fn unlock_private_pages(&mut self, start: usize, end: usize) -> Result<(), NTSTATUS> {
        if !self.locked.range(..=start).next_back().is_some_and(|(_, &right)| end <= right) {
            return Err(STATUS_NOT_LOCKED);
        }
        // A 4 KiB unlock may release its host page only when no remaining
        // sibling is pinned. Repeated locks have no reference count.
        let mut first = start & !(HOST_PAGE - 1);
        let mut last = end.next_multiple_of(HOST_PAGE);
        if self.has_lock(first, start) {
            first += HOST_PAGE;
        }
        if self.has_lock(end, last) {
            last -= HOST_PAGE;
        }
        if first < last && libc::munlock(first as LPCVOID, last - first) != 0 {
            return Err(crate::ntdll::STATUS_ACCESS_DENIED);
        }
        Self::remove_interval(&mut self.locked, start, end);
        Ok(())
    }

    /// Release all held fragments before the backing pages disappear.
    /// The mutex spans every host operation, including final teardown.
    unsafe fn release_locks(&mut self, start: usize, end: usize) -> Result<(), NtVmError> {
        while let Some((&lo, &hi)) = self.locked.range(..end).next_back() {
            if hi <= start {
                break;
            }
            self.unlock_private_pages(start.max(lo), end.min(hi))
                .map_err(|_| NtVmError::AccessDenied)?;
        }
        Ok(())
    }
}

pub(crate) unsafe fn nt_lock_virtual_memory(
    address: usize, size: usize, flags: u32, lock: bool,
) -> Result<(usize, usize), NTSTATUS> {
    use crate::ntdll::{STATUS_ACCESS_DENIED, STATUS_INVALID_PARAMETER};
    const MAP_PROCESS: u32 = 1;
    if flags != MAP_PROCESS || size == 0 || address == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let start = address & !(PAGE - 1);
    let end = address.checked_add(size)
        .and_then(|raw| raw.checked_next_multiple_of(PAGE))
        .filter(|&value| value <= isize::MAX as usize)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    let mut vm = vm_lock();
    let Some((base, view)) = vm.alloc_containing(start) else {
        return Err(STATUS_ACCESS_DENIED);
    };
    if view.kind != MEM_PRIVATE || end - base > view.size || view.placeholder == Placeholder::Free {
        return Err(STATUS_ACCESS_DENIED);
    }
    if lock {
        let mut at = start;
        while at < end {
            let Some((_, seg)) = vm.segs.range(..=at).next_back() else { return Err(STATUS_ACCESS_DENIED) };
            if at >= seg.end || seg.state != MEM_COMMIT || seg.prot & (PAGE_GUARD | PAGE_NOACCESS) != 0 {
                return Err(STATUS_ACCESS_DENIED);
            }
            at = end.min(seg.end);
        }
        // A mixed host page can be inaccessible even if one subpage is
        // readable. Do not consume or temporarily open a guest guard.
        let mut at = start;
        while at < end {
            at = end.min(accessible_host_end(at, false).ok_or(STATUS_ACCESS_DENIED)?);
        }
        vm.lock_private_pages(start, end)?;
    } else {
        vm.unlock_private_pages(start, end)?;
    }
    Ok((start, end - start))
}

pub unsafe extern "win64" fn VirtualLock(a: *mut c_void, size: usize) -> BOOL {
    match nt_lock_virtual_memory(a as usize, size, 1, true) {
        Ok(_) => TRUE,
        Err(status) => memory_status(status),
    }
}

pub unsafe extern "win64" fn VirtualUnlock(a: *mut c_void, size: usize) -> BOOL {
    match nt_lock_virtual_memory(a as usize, size, 1, false) {
        Ok(_) => TRUE,
        Err(status) => memory_status(status),
    }
}

pub unsafe extern "win64" fn FlushInstructionCache(_p: HANDLE, a: *const c_void, s: usize) -> BOOL {
    if !a.is_null() && s > 0 {
        let start = (a as usize) & !(PAGE - 1);
        let end = ((a as usize).saturating_add(s) + PAGE - 1) & !(PAGE - 1);
        note_code_region(start, end);
    }
    TRUE
}

pub unsafe extern "win64" fn FlushProcessWriteBuffers() {
    let _ = flush_process_write_buffers();
}

/// The Win32 API returns void, but the NT entry point needs the outcome of
/// the process-wide barrier. A fence on just the calling core is insufficient.
pub(crate) unsafe fn flush_process_write_buffers() -> bool {
    // Issue a real process-wide IPI/serialization barrier across every active thread in
    // this task. On Darwin, `thread_suspend` invokes XNU `thread_wait`, delivering a
    // cross-CPU AST/IPI to any core running that thread and waiting until it leaves
    // userspace (full hardware memory barrier + pipeline serialization) before we
    // immediately resume it. Serializing callers with `FLUSH_LOCK` prevents mutual
    // suspension, and zero heap allocations occur between suspend and resume.
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    #[cfg(target_vendor = "apple")]
    let completed = {
        static FLUSH_LOCK: Mutex<()> = Mutex::new(());
        let _g = crate::thread::defer_lock(&FLUSH_LOCK);
        extern "C" {
            static mach_task_self_: libc::mach_port_t;
            fn mach_thread_self() -> libc::mach_port_t;
            fn task_threads(
                target_task: libc::mach_port_t,
                act_list: *mut *mut libc::mach_port_t,
                act_list_cnt: *mut u32,
            ) -> i32;
            fn thread_suspend(target_act: libc::mach_port_t) -> i32;
            fn thread_resume(target_act: libc::mach_port_t) -> i32;
            fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
            fn mach_vm_deallocate(task: libc::mach_port_t, address: u64, size: u64) -> i32;
        }
        let task = mach_task_self_;
        let me = mach_thread_self();
        let mut list: *mut libc::mach_port_t = std::ptr::null_mut();
        let mut count: u32 = 0;
        // Without a valid self port we could accidentally suspend the caller.
        let have_self = me != 0 && me != u32::MAX;
        let mut ok = false;
        if have_self && task_threads(task, &mut list, &mut count) == 0 && !list.is_null() {
            ok = count != 0;
            for i in 0..count as usize {
                let port = *list.add(i);
                // Always resume immediately after a successful suspend. Do
                // not stop iterating on failure: each send right needs release.
                if port != me && (thread_suspend(port) != 0 || thread_resume(port) != 0) {
                    ok = false;
                }
                let _ = mach_port_deallocate(task, port);
            }
            let bytes = (count as u64) * (std::mem::size_of::<libc::mach_port_t>() as u64);
            let _ = mach_vm_deallocate(task, list as u64, bytes);
        }
        if have_self {
            let _ = mach_port_deallocate(task, me);
        }
        ok
    };
    #[cfg(not(target_vendor = "apple"))]
    let completed = false;
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    completed
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c (PrefetchVirtualMemory) and
// dlls/ntdll/unix/virtual.c (prefetch_memory), Copyright 1997, 2002, 2020
// Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

// Darwin MADV_WILLNEED on an untouched private page can instantiate a new
// zero page. Prefetch is for data already backed by a file or the pager.
// Coalesce adjacent eligible host pages into one request.
fn prefetch_residency(
    base: usize, states: &[libc::c_char], mut advise: impl FnMut(usize, usize) -> bool,
) -> bool {
    let needs_io = |value: libc::c_char| {
        let state = value as u8;
        state & MINCORE_INCORE == 0
            && (state & MINCORE_ANONYMOUS == 0 || state & MINCORE_PAGED_OUT != 0)
    };
    let mut i = 0;
    while i < states.len() {
        if !needs_io(states[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < states.len() && needs_io(states[i]) {
            i += 1;
        }
        if !advise(base + start * HOST_PAGE, (i - start) * HOST_PAGE) {
            return false;
        }
    }
    true
}

fn prefetch_guest_range(start: usize, end: usize) -> bool {
    // Clip to registered, accessible regions. Windows accepts requests that
    // overlap holes. Never use a guest-supplied range as a host VM hint.
    let vm = vm_lock();
    let first = vm.segs.range(..=start).next_back().map_or(start, |(&base, _)| base);
    let mut advised_end = 0;
    for (&base, seg) in vm.segs.range(first..end) {
        if seg.end <= start || seg.state != MEM_COMMIT || seg.prot & (PAGE_GUARD | PAGE_NOACCESS) != 0 {
            continue;
        }
        let Some((view, allocation)) = vm.alloc_containing(base) else { continue };
        let lo = base.max(start);
        let hi = seg.end.min(end).min(view + allocation.size);
        if lo >= hi {
            continue;
        }
        let mut pos = (lo & !(HOST_PAGE - 1)).max(advised_end);
        let Some(mut limit) = hi.checked_next_multiple_of(HOST_PAGE) else { return false };
        // Protected 4 KiB siblings can share the first or last host page.
        if pos < view || vm.has_protected_subpage(pos, None) {
            pos += HOST_PAGE;
        }
        if pos < limit && vm.has_protected_subpage(limit - HOST_PAGE, None) {
            limit -= HOST_PAGE;
        }
        while pos < limit {
            // Fixed storage bounds each residency query to at most 1 MiB.
            const BATCH: usize = 1024 * 1024;
            let mut states = [0 as libc::c_char; BATCH / PAGE];
            let bytes = (limit - pos).min(BATCH);
            if unsafe { libc::mincore(pos as *const c_void, bytes, states.as_mut_ptr()) } != 0 {
                return false;
            }
            if !prefetch_residency(pos, &states[..bytes / HOST_PAGE], |addr, size| unsafe {
                libc::madvise(addr as LPVOID, size, libc::MADV_WILLNEED) == 0
            }) {
                return false;
            }
            pos += bytes;
        }
        advised_end = advised_end.max(limit);
    }
    true
}

pub(crate) unsafe fn prefetch_virtual_memory(
    process: HANDLE, count: usize, entries: LPCVOID, flags: u32,
) -> NTSTATUS {
    use crate::ntdll::{
        STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_SUCCESS,
        STATUS_UNSUCCESSFUL,
    };
    const STATUS_INVALID_PARAMETER_3: NTSTATUS = 0xc000_00f1u32 as i32;
    const STATUS_INVALID_PARAMETER_4: NTSTATUS = 0xc000_00f2u32 as i32;
    const STATUS_INVALID_PARAMETER_5: NTSTATUS = 0xc000_00f3u32 as i32;
    let Some(bytes) = count.checked_mul(std::mem::size_of::<[usize; 2]>())
        .filter(|&n| n != 0 && n <= isize::MAX as usize)
    else {
        return STATUS_INVALID_PARAMETER_3;
    };
    if flags != 0 {
        return STATUS_INVALID_PARAMETER_5;
    }
    if let Err(e) = check_vm_process_handle(process) {
        return if e == NtVmError::AccessDenied { STATUS_ACCESS_DENIED } else { STATUS_INVALID_HANDLE };
    }
    if entries.is_null() || inaccessible(entries as usize, bytes, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let entry = |index: usize| {
        let [addr, size] = entries.cast::<[usize; 2]>().add(index).read_unaligned();
        let end = addr.checked_add(size)?;
        (size != 0 && end <= isize::MAX as usize).then_some((addr, end))
    };
    // Validate the complete array before submitting any advice. Recheck
    // each pair on use rather than allocating a caller-sized temporary.
    if (0..count).any(|i| entry(i).is_none()) {
        return STATUS_INVALID_PARAMETER_4;
    }
    for i in 0..count {
        let Some((start, end)) = entry(i) else { return STATUS_INVALID_PARAMETER_4 };
        if !prefetch_guest_range(start, end) {
            return STATUS_UNSUCCESSFUL;
        }
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn PrefetchVirtualMemory(
    process: HANDLE, count: usize, entries: LPVOID, flags: u32,
) -> BOOL {
    memory_status(prefetch_virtual_memory(process, count, entries, flags))
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c (DiscardVirtualMemory),
// Copyright 1997 Alexandre Julliard, LGPL-2.1-or-later. Use the same
// backend as MEM_RESET after checking the stricter Win32 contract.
pub unsafe extern "win64" fn DiscardVirtualMemory(a: *mut c_void, s: usize) -> u32 {
    if memdiag() {
        memdiag_log(format_args!("DiscardVirtualMemory({a:p}, {s:#x})"));
    }
    let start = a as usize;
    if s == 0 || (start | s) & (PAGE - 1) != 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(end) = start.checked_add(s) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let mut vm = vm_lock();
    let Some((base, view)) = vm.alloc_containing(start) else {
        return err::ERROR_INVALID_ADDRESS;
    };
    if view.kind != MEM_PRIVATE || view.placeholder == Placeholder::Free || end - base > view.size {
        return err::ERROR_INVALID_ADDRESS;
    }
    // Validate the full range before any advice. A protected suffix must
    // leave even a valid, writable prefix untouched.
    let mut at = start;
    while at < end {
        let Some((_, seg)) = vm.segs.range(..=at).next_back() else {
            return err::ERROR_INVALID_ADDRESS;
        };
        if at >= seg.end || seg.state != MEM_COMMIT {
            return err::ERROR_INVALID_ADDRESS;
        }
        if seg.prot != PAGE_READWRITE {
            return err::ERROR_INVALID_PARAMETER;
        }
        at = seg.end;
    }
    let outcome = vm.reset_registered_pages(start, end);
    drop(vm);
    match outcome {
        Ok(true) => err::ERROR_SUCCESS,
        Ok(false) => {
            log::warn!(
                "DiscardVirtualMemory requires a complete {HOST_PAGE}-byte host page for discard"
            );
            err::ERROR_NOT_SUPPORTED
        }
        Err(e) => e.to_win32(),
    }
}

pub unsafe extern "win64" fn OfferVirtualMemory(_a: *mut c_void, _s: usize, _p: u32) -> u32 {
    0
}

pub unsafe extern "win64" fn ReclaimVirtualMemory(_a: *const c_void, _s: usize) -> u32 {
    0
}

// ---------------------------------------------------------------------------
// Heaps
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetProcessHeap() -> HANDLE {
    heap::process_heap()
}

pub unsafe extern "win64" fn GetProcessHeaps(n: u32, out: *mut HANDLE) -> u32 {
    // Shared with RtlGetProcessHeaps. Wine 12.0-rc2 dlls/ntdll/heap.c
    // leaves a short array untouched. The registry lock is released before
    // checking guest memory, and excess caller capacity is never probed.
    let all = heap::all_heaps();
    if (n as usize) >= all.len() {
        let len = std::mem::size_of_val(&all[..]);
        let bytes = std::slice::from_raw_parts(all.as_ptr().cast::<u8>(), len);
        if !guest_io_accessible(out as usize, len, true) || write_guest_io_bytes(out.cast(), bytes).is_err() {
            crate::teb::set_last_error(err::ERROR_NOACCESS);
            return 0;
        }
    }
    all.len() as u32
}

// Heap wrappers share NT heap storage and status handling. Adapted from Wine
// 12.0-rc2 dlls/kernel32/heap.c and dlls/kernelbase/memory.c, Copyright
// 1995-1997 Alexandre Julliard, 1996 Huw Davies, 1998 Ulrich Weigand,
// and dlls/ntdll/heap.c, Copyright 1996 Alexandre Julliard, 1998 Ulrich
// Weigand. SPDX-License-Identifier: LGPL-2.1-or-later
pub unsafe extern "win64" fn HeapCreate(opts: u32, init: usize, max: usize) -> HANDLE {
    let null = std::ptr::null_mut();
    let h = crate::ntdll::RtlCreateHeap(opts, null, max, init, null, null);
    if h.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    h
}

pub unsafe extern "win64" fn HeapDestroy(h: HANDLE) -> BOOL {
    if heap::destroy_heap(h) {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn HeapAlloc(h: HANDLE, flags: u32, size: usize) -> *mut c_void {
    heap::alloc_with_flags(h, size, flags).unwrap_or_else(|status| {
        crate::ntdll::RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status);
        std::ptr::null_mut()
    })
}

pub unsafe extern "win64" fn HeapFree(h: HANDLE, flags: u32, p: *mut c_void) -> BOOL {
    if heap::free_in(h, flags, p) {
        TRUE
    } else {
        crate::ntdll::RtlSetLastWin32ErrorAndNtStatusFromNtStatus(crate::ntdll::STATUS_INVALID_PARAMETER);
        FALSE
    }
}

pub unsafe extern "win64" fn HeapReAlloc(h: HANDLE, flags: u32, p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return std::ptr::null_mut();
    }
    heap::realloc_with_flags(h, p, size, flags).unwrap_or_else(|status| {
        crate::ntdll::RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status);
        std::ptr::null_mut()
    })
}

pub unsafe extern "win64" fn HeapSize(h: HANDLE, flags: u32, p: *const c_void) -> usize {
    heap::size_in(h, flags, p).unwrap_or_else(|| {
        crate::ntdll::RtlSetLastWin32ErrorAndNtStatusFromNtStatus(crate::ntdll::STATUS_INVALID_PARAMETER);
        usize::MAX
    })
}

pub unsafe extern "win64" fn HeapValidate(h: HANDLE, flags: u32, p: *const c_void) -> BOOL {
    crate::ntdll::RtlValidateHeap(h, flags, p) as BOOL
}

pub unsafe extern "win64" fn HeapCompact(h: HANDLE, flags: u32) -> usize {
    match crate::heap::compact_capacity(h, flags) {
        Ok(n) => n,
        Err(status) => {
            crate::teb::set_last_error(crate::ntdll::ntstatus_to_win32(status as u32));
            0
        }
    }
}

pub unsafe extern "win64" fn HeapLock(h: HANDLE) -> BOOL {
    crate::ntdll::RtlLockHeap(h) as BOOL
}

pub unsafe extern "win64" fn HeapUnlock(h: HANDLE) -> BOOL {
    crate::ntdll::RtlUnlockHeap(h) as BOOL
}

pub unsafe extern "win64" fn HeapWalk(h: HANDLE, entry: *mut c_void) -> BOOL {
    if entry.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if inaccessible(entry as usize, 8, false).is_some() {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    // Win64 PROCESS_HEAP_ENTRY has a 32-bit size and BUSY flag 4.
    let prev = std::ptr::read_unaligned(entry as *const *const c_void);
    match heap::walk_checked(h, prev) {
        Ok((ptr, sz, overhead)) => {
            if inaccessible(entry as usize, 40, true).is_some() {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            }
            let p = entry as *mut u8;
            std::ptr::write_bytes(p, 0, 40);
            std::ptr::write_unaligned(p as *mut *mut c_void, ptr);
            std::ptr::write_unaligned(p.add(8) as *mut u32, sz.min(u32::MAX as usize) as u32);
            std::ptr::write_unaligned(p.add(12), overhead);
            std::ptr::write_unaligned(p.add(14) as *mut u16, 0x0004u16);
            TRUE
        }
        Err(status) => memory_status(status),
    }
}

pub unsafe extern "win64" fn HeapSetInformation(h: HANDLE, class: u32, info: *mut c_void, len: usize) -> BOOL {
    memory_status(crate::ntdll::RtlSetHeapInformation(h, class, info, len))
}

pub unsafe extern "win64" fn HeapQueryInformation(h: HANDLE, class: u32, info: *mut c_void, len: usize, ret: *mut usize) -> BOOL {
    memory_status(crate::ntdll::RtlQueryHeapInformation(h, class, info, len, ret))
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c and include/minwinbase.h,
// Copyright 1997 Alexandre Julliard, LGPL-2.1-or-later. Private heaps
// have no uncommitted regions. Sum live host allocation extents under
// one lock, including allocator overhead in committed bytes only.
pub unsafe extern "win64" fn HeapSummary(h: HANDLE, flags: u32, summary: LPVOID) -> BOOL {
    const SIZE: usize = 40; // DWORD cb, four padding bytes, four SIZE_T counts
    if summary.is_null() || flags != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut cb = [0; 4];
    if !guest_io_accessible(summary as usize, cb.len(), false)
        || read_guest_io_bytes(summary.cast(), &mut cb).is_err()
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    if u32::from_ne_bytes(cb) as usize != SIZE {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !guest_io_accessible(summary as usize, SIZE, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let (allocated, committed) = match heap::summary(h) {
        Ok(totals) => totals,
        Err(status) => {
            if status == crate::ntdll::STATUS_NOT_SUPPORTED {
                log::warn!("HeapSummary cannot total an unindexed process or shadow heap");
            }
            return memory_status(status);
        }
    };
    let counts = [allocated, committed, committed, committed];
    let bytes = std::slice::from_raw_parts(counts.as_ptr().cast::<u8>(), std::mem::size_of_val(&counts));
    if write_guest_io_bytes(summary.cast::<u8>().add(8), bytes).is_err() {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    TRUE
}

// Local and global memory share a heap. Semantics and the guest-visible slot
// layout follow Wine 12.0-rc2 dlls/kernelbase/memory.c (Copyright 1997
// Alexandre Julliard) and dlls/kernel32/heap.c (Copyright 1995, 1996 Alexandre
// Julliard, 1996 Huw Davies, 1998 Ulrich Weigand), LGPL-2.1-or-later.
const LMEM_MOVEABLE: u32 = 0x2;
const LMEM_ZEROINIT: u32 = 0x40;
const LMEM_MODIFY: u32 = 0x80;
const LMEM_DISCARDABLE: u32 = 0xf00;
const GMEM_DISCARDABLE: u32 = 0x100;
const GMEM_DDESHARE: u32 = 0x2000;
const GMEM_DISCARDED: u32 = 0x4000;
const GMEM_INVALID_HANDLE: u32 = 0x8000;
const ERROR_DISCARDED: u32 = 157;
const ERROR_NOT_LOCKED: u32 = 158;

// Some callers inspect the handle directly. Its address points at the second
// word in a 16-byte entry and stays fixed across reallocations. Never take
// ownership of a pointer read from a guest-writable slot.
#[repr(C, align(16))]
struct GlobalSlot {
    state: std::sync::atomic::AtomicUsize,
    data: std::sync::atomic::AtomicUsize,
}

pub(crate) fn global_handle_bounds() -> [usize; 2] {
    let slots = GLOBAL_SLOTS.as_ptr_range();
    [slots.start as usize, slots.end as usize]
}

static GLOBAL_SLOTS: [GlobalSlot; 0x10000] = [const {
    GlobalSlot {
        state: std::sync::atomic::AtomicUsize::new(0),
        data: std::sync::atomic::AtomicUsize::new(0),
    }
}; 0x10000];

#[derive(Clone, Copy)]
struct MovableBlock {
    data: usize,
    flags: u32,
    locks: u8,
    // Borrowed runtime memory is visible to LocalLock, never guest-owned.
    borrowed_size: Option<usize>,
}

impl MovableBlock {
    fn publish(self, index: usize) {
        use std::sync::atomic::Ordering::Release;
        let mut state = 3 | ((self.locks as usize) << 16); // USED | MOVEABLE
        if self.flags & GMEM_DISCARDABLE != 0 {
            state |= 4;
        }
        if self.data == 0 {
            state |= 8;
        }
        if self.flags & GMEM_DDESHARE != 0 {
            state |= 0x8000;
        }
        GLOBAL_SLOTS[index].data.store(self.data, Release);
        GLOBAL_SLOTS[index].state.store(state, Release);
    }
}

struct MovableTable {
    entries: Vec<Option<MovableBlock>>,
    free: Vec<usize>,
    by_data: BTreeMap<usize, usize>,
    // An owner can retire a view while guest LocalLock calls are outstanding.
    retired_views: BTreeMap<usize, Box<[std::cell::UnsafeCell<u64>]>>,
}

static MOVABLE: Mutex<MovableTable> = Mutex::new(MovableTable {
    entries: Vec::new(),
    free: Vec::new(),
    by_data: BTreeMap::new(),
    retired_views: BTreeMap::new(),
});

fn slot_handle(index: usize) -> HANDLE {
    GLOBAL_SLOTS[index].data.as_ptr().cast()
}

impl MovableTable {
    fn index(&self, handle: HANDLE) -> Option<usize> {
        let offset = (handle as usize).checked_sub(slot_handle(0) as usize)?;
        let index = offset / std::mem::size_of::<GlobalSlot>();
        self.entries.get(index)?.as_ref()?;
        (slot_handle(index) == handle).then_some(index)
    }

    unsafe fn insert(&mut self, data: HANDLE, flags: u32, global: bool, fresh_size: Option<usize>) -> HANDLE {
        let index = if let Some(index) = self.free.pop() {
            index
        } else if self.entries.len() < GLOBAL_SLOTS.len() {
            self.entries.push(None);
            self.entries.len() - 1
        } else {
            return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
        };
        let handle = slot_handle(index);
        if !data.is_null() {
            if let Some(size) = fresh_size {
                heap::init_user_value(data, size, handle);
            } else {
                // GlobalReAlloc(GMEM_MODIFY | GMEM_MOVEABLE) keeps the
                // existing pointer. Plain process-heap blocks may lack a
                // user-info tail, in which case by_data retains the mapping.
                let process = heap::process_heap();
                let opts = heap::HEAP_NO_SERIALIZE;
                if crate::ntdll::RtlSetUserValueHeap(process, opts, data, handle) == 0
                    && !matches!(heap::user_info(process, opts, data, None, None), Ok((None, _)))
                {
                    self.free.push(index);
                    return memory_error(err::ERROR_INVALID_HANDLE);
                }
            }
        }
        let mut attrs = if global { flags & GMEM_DDESHARE } else { 0 };
        if flags & LMEM_DISCARDABLE != 0 {
            attrs |= GMEM_DISCARDABLE;
        }
        let block = MovableBlock {
            data: data as usize,
            flags: attrs,
            locks: 0,
            borrowed_size: None,
        };
        self.entries[index] = Some(block);
        if !data.is_null() {
            self.by_data.insert(data as usize, index);
        }
        block.publish(index);
        handle
    }
}

/// A stable, word-aligned guest buffer. Only the owner and the last guest
/// unlock together can release the allocation and recycle the handle.
pub(crate) struct LocalView {
    index: usize,
    words: Box<[std::cell::UnsafeCell<u64>]>,
}

impl LocalView {
    pub(crate) fn new(size: usize) -> Option<Self> {
        if size == 0 {
            return None;
        }
        let mut words = Vec::new();
        words.try_reserve_exact(size.div_ceil(8)).ok()?;
        words.resize_with(size.div_ceil(8), || std::cell::UnsafeCell::new(0u64));
        let words = words.into_boxed_slice();
        let data = words[0].get();
        let mut table = crate::thread::defer_lock(&MOVABLE);
        let handle = unsafe { table.insert(std::ptr::null_mut(), 0, false, None) };
        let index = table.index(handle)?;
        let block = table.entries[index].as_mut()?;
        block.data = data as usize;
        block.borrowed_size = Some(size);
        block.publish(index);
        table.by_data.insert(data as usize, index);
        Some(Self { index, words })
    }

    pub(crate) fn data(&self) -> *mut u8 {
        self.words.as_ptr().cast_mut().cast()
    }

    pub(crate) fn handle(&self) -> HANDLE {
        slot_handle(self.index)
    }
}

impl Drop for LocalView {
    fn drop(&mut self) {
        let mut table = crate::thread::defer_lock(&MOVABLE);
        if table.entries[self.index].unwrap().locks != 0 {
            table.retired_views.insert(self.index, std::mem::take(&mut self.words));
        } else {
            table.release_view(self.index);
        }
    }
}

impl MovableTable {
    fn release_view(&mut self, index: usize) {
        use std::sync::atomic::Ordering::Release;
        let block = self.entries[index].take().unwrap();
        self.by_data.remove(&block.data);
        GLOBAL_SLOTS[index].data.store(0, Release);
        GLOBAL_SLOTS[index].state.store(0, Release);
        self.free.push(index);
    }
}

fn memory_error(error: u32) -> HANDLE {
    crate::teb::set_last_error(error);
    std::ptr::null_mut()
}

// Local and global blocks belong to the process heap. The guest-visible
// user value is a lookup result only. Ownership stays in MOVABLE, so
// RtlSetUserValueHeap cannot redirect a later free or reallocation.
fn local_heap_flags(flags: u32) -> u32 {
    let zero = if flags & LMEM_ZEROINIT != 0 { heap::HEAP_ZERO_MEMORY } else { 0 };
    0x200 | heap::HEAP_ADD_USER_INFO | zero
}

unsafe fn local_pointer(ptr: HANDLE) -> bool {
    heap::size_in(heap::process_heap(), heap::HEAP_NO_SERIALIZE, ptr).is_some()
}

/// Recognize a live memory object, including zero-sized HGLOBALs.
pub(crate) unsafe fn is_global_handle(handle: HANDLE) -> bool {
    let table = crate::thread::defer_lock(&MOVABLE);
    table.index(handle).is_some() || local_pointer(handle)
}

unsafe fn local_alloc(flags: u32, size: usize, global: bool) -> HANDLE {
    let movable = flags & LMEM_MOVEABLE != 0;
    let len = if global && !movable && size == 0 { 1 } else { size };
    let data = if movable && len == 0 {
        std::ptr::null_mut()
    } else {
        match heap::alloc_with_flags(heap::process_heap(), len, local_heap_flags(flags)) {
            Ok(ptr) => ptr,
            Err(_) => return memory_error(err::ERROR_NOT_ENOUGH_MEMORY),
        }
    };
    if !movable {
        heap::init_user_value(data, len, data);
        return data;
    }
    let handle = heap::with_process_heap_gate(|| {
        crate::thread::defer_lock(&MOVABLE).insert(data, flags, global, Some(len))
    });
    if handle.is_null() {
        heap::free(data);
    }
    handle
}

// MOVABLE is already held. Avoid waiting on the process-heap lock in the
// opposite order to an application using HeapLock and then GlobalLock.
unsafe fn resize_local_data(
    data: HANDLE, size: usize, flags: u32, in_place: bool, slot: Option<HANDLE>,
) -> HANDLE {
    let mut opts = local_heap_flags(flags) | heap::HEAP_NO_SERIALIZE;
    let process = heap::process_heap();
    let result = if data.is_null() {
        heap::alloc_with_flags(process, size, opts)
    } else {
        if in_place {
            opts |= heap::HEAP_REALLOC_IN_PLACE_ONLY;
        }
        heap::realloc_with_flags(process, data, size, opts)
    };
    match result {
        Ok(ptr) => {
            heap::init_user_value(ptr, size, slot.unwrap_or(ptr));
            ptr
        }
        Err(_) => memory_error(err::ERROR_NOT_ENOUGH_MEMORY),
    }
}

pub unsafe extern "win64" fn LocalAlloc(flags: u32, size: usize) -> HANDLE {
    local_alloc(flags, size, false)
}

pub unsafe extern "win64" fn GlobalAlloc(flags: u32, size: usize) -> HANDLE {
    local_alloc(flags, size, true)
}

pub unsafe extern "win64" fn LocalFree(handle: HANDLE) -> HANDLE {
    heap::with_process_heap_gate(|| local_free(handle))
}

/// Serialize the ownership check with LocalFree and GlobalReAlloc. A
/// converted movable block must be released through its new handle.
pub(crate) unsafe fn free_local_result(handle: HANDLE, owner: heap::ResultOwner) {
    if handle.is_null() || crate::shadow::heap_on() {
        return;
    }
    heap::with_process_heap_gate(|| {
        let table = crate::thread::defer_lock(&MOVABLE);
        if !table.by_data.contains_key(&(handle as usize)) {
            owner.free_fixed(handle);
        }
    });
}

unsafe fn local_free(handle: HANDLE) -> HANDLE {
    use std::sync::atomic::Ordering::Release;
    if handle.is_null() {
        return handle;
    }
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        if table.entries[index].unwrap().borrowed_size.is_some() {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return handle;
        }
        let data = table.entries[index].unwrap().data;
        if heap::free_in(heap::process_heap(), heap::HEAP_NO_SERIALIZE, data as HANDLE) {
            table.by_data.remove(&data);
            table.entries[index] = None;
            table.free.push(index);
            GLOBAL_SLOTS[index].data.store(0, Release);
            GLOBAL_SLOTS[index].state.store(0, Release);
            return std::ptr::null_mut();
        }
    } else if !table.by_data.contains_key(&(handle as usize))
        && local_pointer(handle)
        && heap::free_in(heap::process_heap(), heap::HEAP_NO_SERIALIZE, handle)
    {
        return std::ptr::null_mut();
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    handle
}

pub unsafe extern "win64" fn GlobalFree(handle: HANDLE) -> HANDLE {
    if !super::retail50::notify_wow_global_free(handle) {
        return std::ptr::null_mut();
    }
    LocalFree(handle)
}

unsafe fn local_realloc(handle: HANDLE, size: usize, flags: u32, global: bool) -> HANDLE {
    let mut table = crate::thread::defer_lock(&MOVABLE);
    let movable = flags & LMEM_MOVEABLE != 0;
    let Some(index) = table.index(handle) else {
        if table.by_data.contains_key(&(handle as usize)) || !local_pointer(handle) {
            return memory_error(err::ERROR_INVALID_HANDLE);
        }
        if flags & LMEM_MODIFY != 0 {
            // Only GlobalReAlloc can convert a fixed allocation in place.
            return if global && movable {
                table.insert(handle, flags, false, None)
            } else {
                handle
            };
        }
        if flags & LMEM_DISCARDABLE != 0 {
            return memory_error(err::ERROR_INVALID_PARAMETER);
        }
        return resize_local_data(handle, size, flags, !movable, None);
    };
    let mut block = table.entries[index].unwrap();
    if block.borrowed_size.is_some() {
        return memory_error(err::ERROR_INVALID_HANDLE);
    }
    if flags & LMEM_MODIFY != 0 {
        if flags & LMEM_DISCARDABLE != 0 {
            block.flags |= GMEM_DISCARDABLE;
        }
    } else {
        if global && block.locks != 0 && (size == 0 || flags & GMEM_DISCARDABLE != 0) {
            // Like GlobalReAlloc in kernel32/heap.c, leave last error untouched.
            return std::ptr::null_mut();
        }
        if flags & LMEM_DISCARDABLE != 0 {
            return memory_error(err::ERROR_INVALID_PARAMETER);
        }
        let data = if size == 0 {
            if !movable || block.locks != 0 {
                return memory_error(err::ERROR_INVALID_PARAMETER);
            }
            if !heap::free_in(heap::process_heap(), heap::HEAP_NO_SERIALIZE, block.data as HANDLE) {
                return memory_error(err::ERROR_INVALID_HANDLE);
            }
            std::ptr::null_mut()
        } else {
            let data = resize_local_data(
                block.data as HANDLE, size, flags, block.locks != 0 && !movable, Some(handle),
            );
            if data.is_null() {
                return data;
            }
            data
        };
        table.by_data.remove(&block.data);
        block.data = data as usize;
        if !data.is_null() {
            table.by_data.insert(block.data, index);
        }
    }
    table.entries[index] = Some(block);
    block.publish(index);
    handle
}

pub unsafe extern "win64" fn LocalReAlloc(handle: HANDLE, size: usize, flags: u32) -> HANDLE {
    heap::with_process_heap_gate(|| local_realloc(handle, size, flags, false))
}

pub unsafe extern "win64" fn GlobalReAlloc(handle: HANDLE, size: usize, flags: u32) -> HANDLE {
    heap::with_process_heap_gate(|| local_realloc(handle, size, flags, true))
}

// Wine checks ordinary fixed pointers without taking the process lock.
// Only movable handles point at the second word of an aligned slot. Always
// enter the process gate before MOVABLE, including for recursive calls.
fn with_movable_gate<T>(handle: HANDLE, action: impl FnOnce() -> T) -> T {
    if handle as usize % std::mem::size_of::<GlobalSlot>() == std::mem::size_of::<usize>() {
        heap::with_process_heap_gate(action)
    } else {
        action()
    }
}

pub unsafe extern "win64" fn LocalLock(handle: HANDLE) -> LPVOID {
    with_movable_gate(handle, || local_lock(handle))
}

unsafe fn local_lock(handle: HANDLE) -> LPVOID {
    if handle.is_null() {
        return handle;
    }
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].as_mut().unwrap();
        if block.data == 0 {
            return memory_error(ERROR_DISCARDED);
        }
        if block.borrowed_size.is_some() && block.locks == u8::MAX {
            return memory_error(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        block.locks = block.locks.saturating_add(1);
        block.publish(index);
        return block.data as LPVOID;
    }
    if local_pointer(handle) {
        return handle;
    }
    memory_error(err::ERROR_INVALID_HANDLE)
}

pub unsafe extern "win64" fn GlobalLock(handle: HANDLE) -> LPVOID {
    LocalLock(handle)
}

unsafe fn local_unlock(handle: HANDLE, global: bool) -> BOOL {
    let mut table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].as_mut().unwrap();
        if block.locks != 0 {
            block.locks -= 1;
            block.publish(index);
            if block.locks != 0 {
                return TRUE;
            }
            if block.borrowed_size.is_some() && table.retired_views.remove(&index).is_some() {
                table.release_view(index);
            }
            crate::teb::set_last_error(0);
            return FALSE;
        }
    } else if !local_pointer(handle) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    } else if global {
        return TRUE;
    }
    crate::teb::set_last_error(ERROR_NOT_LOCKED);
    FALSE
}

pub unsafe extern "win64" fn LocalUnlock(handle: HANDLE) -> BOOL {
    with_movable_gate(handle, || local_unlock(handle, false))
}

pub unsafe extern "win64" fn GlobalUnlock(handle: HANDLE) -> BOOL {
    with_movable_gate(handle, || local_unlock(handle, true))
}

pub unsafe extern "win64" fn LocalSize(handle: HANDLE) -> usize {
    heap::with_process_heap_gate(|| local_size(handle))
}

unsafe fn local_size(handle: HANDLE) -> usize {
    let table = crate::thread::defer_lock(&MOVABLE);
    let ptr = if let Some(index) = table.index(handle) {
        if let Some(size) = table.entries[index].unwrap().borrowed_size {
            return size;
        }
        let data = table.entries[index].unwrap().data;
        if data == 0 {
            return 0;
        }
        data as HANDLE
    } else {
        handle
    };
    heap::size_in(heap::process_heap(), heap::HEAP_NO_SERIALIZE, ptr).unwrap_or_else(|| {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        0
    })
}

pub unsafe extern "win64" fn GlobalSize(handle: HANDLE) -> usize {
    LocalSize(handle)
}

pub unsafe extern "win64" fn LocalHandle(ptr: *const c_void) -> HANDLE {
    heap::with_process_heap_gate(|| local_handle(ptr))
}

unsafe fn local_handle(ptr: *const c_void) -> HANDLE {
    if ptr.is_null() {
        return memory_error(err::ERROR_INVALID_PARAMETER);
    }
    let table = crate::thread::defer_lock(&MOVABLE);
    if let Some(&index) = table.by_data.get(&(ptr as usize)) {
        if table.entries[index].unwrap().borrowed_size.is_some() {
            return slot_handle(index);
        }
    }
    match heap::user_info(heap::process_heap(), heap::HEAP_NO_SERIALIZE, ptr.cast_mut(), None, None) {
        Ok((Some(value), _)) => value,
        Ok((None, _)) => table.by_data.get(&(ptr as usize)).map_or(ptr.cast_mut(), |&i| slot_handle(i)),
        Err(_) => memory_error(err::ERROR_INVALID_HANDLE),
    }
}

pub unsafe extern "win64" fn GlobalHandle(ptr: *const c_void) -> HANDLE {
    LocalHandle(ptr)
}

pub unsafe extern "win64" fn GlobalFlags(handle: HANDLE) -> u32 {
    heap::with_process_heap_gate(|| global_flags(handle))
}

unsafe fn global_flags(handle: HANDLE) -> u32 {
    let table = crate::thread::defer_lock(&MOVABLE);
    if let Some(index) = table.index(handle) {
        let block = table.entries[index].unwrap();
        let state = if block.data == 0 { GMEM_DISCARDED } else { 0 };
        return block.flags | state | block.locks as u32;
    }
    if local_pointer(handle) {
        return 0;
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    GMEM_INVALID_HANDLE
}

pub unsafe extern "win64" fn LocalFlags(handle: HANDLE) -> u32 {
    let flags = GlobalFlags(handle);
    if flags & GMEM_DISCARDABLE != 0 {
        flags | LMEM_DISCARDABLE
    } else {
        flags
    }
}

pub unsafe extern "win64" fn GlobalWire(handle: HANDLE) -> LPVOID {
    GlobalLock(handle)
}

pub unsafe extern "win64" fn GlobalUnWire(handle: HANDLE) -> BOOL {
    GlobalUnlock(handle)
}

pub unsafe extern "win64" fn GlobalFix(handle: HANDLE) {
    GlobalLock(handle);
}

pub unsafe extern "win64" fn GlobalUnfix(handle: HANDLE) {
    GlobalUnlock(handle);
}

// Resource notifications are waitable events. Wine 12.0-rc2
// dlls/kernelbase/memory.c (Copyright 1997 Alexandre Julliard,
// LGPL-2.1-or-later) also accepts ordinary event handles.
pub unsafe extern "win64" fn QueryMemoryResourceNotification(handle: HANDLE, state: *mut BOOL) -> BOOL {
    if !guest_io_accessible(state as usize, std::mem::size_of::<BOOL>(), true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let signaled = match super::threads::WaitForSingleObject(handle, 0) {
        WAIT_OBJECT_0 => TRUE,
        WAIT_TIMEOUT => FALSE,
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    if write_guest_io_bytes(state.cast(), &signaled.to_ne_bytes()).is_err() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

// Win64 entry points for caller-owned contexts. The shared implementation and
// Wine 12.0-rc2 source attribution are in memory/context.rs.
pub(crate) mod context;

unsafe fn memory_status(status: NTSTATUS) -> BOOL {
    if status == crate::ntdll::STATUS_SUCCESS {
        TRUE
    } else {
        crate::ntdll::RtlSetLastWin32ErrorAndNtStatusFromNtStatus(status);
        FALSE
    }
}

pub unsafe extern "win64" fn InitializeContext(
    buffer: LPVOID, flags: u32, context: *mut *mut u8, length: *mut u32,
) -> BOOL {
    InitializeContext2(buffer, flags, context, length, u64::MAX)
}

pub unsafe extern "win64" fn InitializeContext2(
    buffer: LPVOID, flags: u32, context: *mut *mut u8, length: *mut u32, compaction_mask: u64,
) -> BOOL {
    let status = context::initialize_win32(buffer.cast(), flags, context, length, compaction_mask);
    if status == crate::ntdll::STATUS_NOT_SUPPORTED {
        log::warn!("InitializeContext2 cannot provide ARM64 extended state (flags={flags:#x})");
    }
    memory_status(status)
}

pub unsafe extern "win64" fn CopyContext(dst: *mut u8, flags: u32, src: *mut u8) -> BOOL {
    let status = context::copy(dst, flags, src);
    if status == crate::ntdll::STATUS_NOT_SUPPORTED {
        log::warn!("CopyContext cannot copy ARM64 extended state (flags={flags:#x})");
    }
    memory_status(status)
}

pub unsafe extern "win64" fn LocateXStateFeature(
    context: *mut u8, feature_id: u32, length: *mut u32,
) -> LPVOID {
    context::locate_feature(context, feature_id, length).cast()
}

pub unsafe extern "win64" fn SetXStateFeaturesMask(context: *mut u8, feature_mask: u64) -> BOOL {
    context::set_features(context, feature_mask)
}

pub(super) unsafe fn get_xstate_features_mask(context: *const u8, feature_mask: *mut u64) -> BOOL {
    context::get_features(context, feature_mask)
}

/// Query the actual host mapping, including shared-cache submaps. The short
/// reply in mach/vm_region.h avoids collecting page statistics on every call.
pub(crate) fn accessible_host_end(at: usize, write: bool) -> Option<usize> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_region_recurse(
            task: libc::mach_port_t, address: *mut u64, size: *mut u64,
            depth: *mut u32, info: *mut i32, count: *mut u32,
        ) -> i32;
    }
    // vm_region_submap_short_info_64, packed to four bytes by the Mach ABI.
    let mut info = [0i32; 12];
    let mut count = info.len() as u32;
    let (mut base, mut size, mut depth) = (at as u64, 0, u32::MAX);
    let status = unsafe {
        mach_vm_region_recurse(
            mach_task_self_, &mut base, &mut size, &mut depth, info.as_mut_ptr(), &mut count,
        )
    };
    let required = if write { libc::PROT_WRITE } else { libc::PROT_READ };
    if status != 0 || base > at as u64 || count < 9 || info[8] != 0 || info[0] & required == 0 {
        return None;
    }
    (base as usize).checked_add(size as usize).filter(|&end| end > at)
}

/// First byte that a direct guest buffer access cannot reach. This is a
/// snapshot, so callers must still synchronize changes to the mapping.
/// Check both the 4 KiB guest protections and the host permissions. Neither
/// alone suffices for adjacent subpages with different protections on ARM64.
pub(crate) fn inaccessible(addr: usize, len: usize, write: bool) -> Option<usize> {
    let Some(end) = addr.checked_add(len) else { return Some(addr) };
    let mut at = addr;
    while at < end {
        let Some(host_end) = accessible_host_end(at, write) else { return Some(at) };
        let stop = end.min(host_end);
        if let Some(blocked) = vm_lock().denied_byte(at, stop, write, false) {
            return Some(blocked);
        }
        at = stop;
    }
    None
}

pub unsafe extern "win64" fn IsBadWritePtr(lp: *mut c_void, ucb: usize) -> BOOL {
    inaccessible(lp as usize, ucb, true).is_some() as BOOL
}

pub unsafe extern "win64" fn IsBadReadPtr(lp: *const c_void, ucb: usize) -> BOOL {
    inaccessible(lp as usize, ucb, false).is_some() as BOOL
}

// Wine 12.0-rc2 dlls/kernel32/virtual.c, Copyright 1997 Alexandre Julliard,
// LGPL-2.1-or-later. Even IsBadCodePtr asks if one byte can be read.
pub unsafe extern "win64" fn IsBadCodePtr(code: LPCVOID) -> BOOL {
    IsBadReadPtr(code, 1)
}

pub unsafe extern "win64" fn IsBadHugeReadPtr(ptr: LPCVOID, size: usize) -> BOOL {
    IsBadReadPtr(ptr, size)
}

pub unsafe extern "win64" fn IsBadHugeWritePtr(ptr: LPVOID, size: usize) -> BOOL {
    IsBadWritePtr(ptr, size)
}

/// Copy the readable prefix into `dst`, stopping at the next 4 KiB guest
/// page boundary. A short read can be resumed at the next byte. Return
/// zero if nothing could be read. If a guard sibling blocks the entire
/// host page, hold the reservation while using an isolated read-only alias.
pub(crate) fn string_page_prefix(addr: usize, dst: &mut [u8]) -> usize {
    if addr == 0 || addr > isize::MAX as usize || dst.is_empty() {
        return 0;
    }
    let room = dst.len().min(PAGE - (addr & (PAGE - 1)));
    let dst = &mut dst[..room];
    let direct = inaccessible(addr, dst.len(), false).map_or(dst.len(), |stop| stop - addr);
    if direct != 0 {
        return if crate::crash::safe_read(addr as u64, &mut dst[..direct]) { direct } else { 0 };
    }
    if HOST_PAGE <= PAGE {
        return 0;
    }
    let hp = addr & !(HOST_PAGE - 1);
    let vm = vm_lock();
    if vm.alloc_containing(addr).is_none() || !vm.has_protected_subpage(hp, None) {
        return 0;
    }
    let Some((_, seg)) = vm.segs.range(..=addr).next_back() else { return 0 };
    if addr >= seg.end || seg.state != MEM_COMMIT || seg.prot & (PAGE_GUARD | PAGE_NOACCESS) != 0 {
        return 0;
    }
    let bytes = dst.len().min(seg.end - addr);
    if unsafe { copy_from_restricted_hpage_via_alias(hp, addr - hp, &mut dst[..bytes]) }.is_err() {
        return 0;
    }
    bytes
}

// Probe and snapshot from the same bytes. IsBadStringPtr accepts a readable
// unterminated prefix, while consumers of a NUL-terminated string require the
// terminator. A probe passes no output and never allocates.
fn scan_string<const WIDTH: usize>(
    mut addr: usize,
    mut remaining: usize,
    mut output: Option<&mut Vec<u8>>,
) -> Result<bool, u32> {
    if !matches!(WIDTH, 1 | 2 | 4) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if addr == 0 {
        return Err(err::ERROR_NOACCESS);
    }
    let mut page = [0u8; PAGE];
    while remaining != 0 {
        // Keep the multiplication bounded even for UINT_PTR_MAX. Avoid
        // looking into a later page when this one contains a terminator.
        let room = PAGE - (addr & (PAGE - 1));
        let units = remaining.min((room / WIDTH).max(1));
        let bytes = units * WIDTH;
        let mut prefix = string_page_prefix(addr, &mut page[..bytes]);
        if prefix != 0 && prefix < WIDTH {
            // An unaligned WCHAR or DWORD may straddle the guest page.
            // Even a zero prefix needs the rest of the unit before we
            // can decide that it is a terminator.
            let next = addr.checked_add(prefix).ok_or(err::ERROR_NOACCESS)?;
            prefix += string_page_prefix(next, &mut page[prefix..WIDTH]);
        }
        let readable = prefix - prefix % WIDTH;
        if readable == 0 {
            return Err(err::ERROR_NOACCESS);
        }
        let nul = page[..readable].chunks_exact(WIDTH).position(|unit| unit == [0; WIDTH]);
        if let Some(dst) = output.as_deref_mut() {
            let used = nul.map_or(readable, |index| index * WIDTH);
            dst.try_reserve(used).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            dst.extend_from_slice(&page[..used]);
        }
        if nul.is_some() {
            return Ok(true);
        }
        addr = addr.checked_add(readable).ok_or(err::ERROR_NOACCESS)?;
        remaining -= readable / WIDTH;
    }
    Ok(false)
}

/// Read an ANSI string (WIDTH=1), UTF-16 string (WIDTH=2), or DWORD list
/// (WIDTH=4) at any guest alignment. The limit counts units including the
/// required zero terminator. Return the original bytes excluding it.
pub(crate) fn read_terminated_bytes<const WIDTH: usize>(
    addr: usize,
    max_units: usize,
) -> Result<Vec<u8>, u32> {
    let mut bytes = Vec::new();
    if scan_string::<WIDTH>(addr, max_units, Some(&mut bytes))? {
        Ok(bytes)
    } else {
        Err(err::ERROR_INSUFFICIENT_BUFFER)
    }
}

/// Decode a checked snapshot with the runtime's read_ansi_z/read_wide_z
/// loss policy. Callers requiring a specific code page use the bytes above.
pub(crate) fn read_terminated_text(addr: usize, wide: bool, max_units: usize) -> Result<String, u32> {
    let bytes = if wide {
        read_terminated_bytes::<2>(addr, max_units)?
    } else {
        match String::from_utf8(read_terminated_bytes::<1>(addr, max_units)?) {
            Ok(text) => return Ok(text),
            Err(e) => e.into_bytes(),
        }
    };
    // A single code unit emits at most three UTF-8 bytes, including
    // U+FFFD. A valid surrogate pair consumes two units for four bytes.
    let units = if wide { bytes.len() / 2 } else { bytes.len() };
    let mut text = String::new();
    let capacity = units.checked_mul(3).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    text.try_reserve_exact(capacity).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    if wide {
        let words = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        for ch in char::decode_utf16(words) {
            text.push(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
    } else {
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
    }
    Ok(text)
}

pub unsafe extern "win64" fn IsBadStringPtrA(ptr: LPCSTR, max: usize) -> BOOL {
    scan_string::<1>(ptr as usize, max, None).is_err() as BOOL
}

pub unsafe extern "win64" fn IsBadStringPtrW(ptr: LPCWSTR, max: usize) -> BOOL {
    scan_string::<2>(ptr as usize, max, None).is_err() as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefetch_filters_resident_and_unbacked_pages_and_coalesces_adjacent_requests() {
        let states = [0, 1, 0x80, 0x80 | 0x20, 0, 0x81, 0].map(|s| s as libc::c_char);
        let mut requests = Vec::new();
        assert!(prefetch_residency(0, &states, |addr, len| {
            requests.push((addr, len));
            true
        }));
        assert_eq!(requests, [(0, HOST_PAGE), (3 * HOST_PAGE, 2 * HOST_PAGE), (6 * HOST_PAGE, HOST_PAGE)]);
        assert!(!prefetch_residency(0, &states, |_, _| false));
        assert!(prefetch_residency(0, &states[1..3], |_, _| unreachable!()));
    }

    #[test]
    fn prefetch_validates_unaligned_entries_before_advising_local_guest_views() {
        use crate::handles::CURRENT_PROCESS;
        unsafe {
            let mut bytes = [0xceu8; 34];
            let entries = bytes.as_mut_ptr().add(1).cast::<[usize; 2]>();
            let call = |count| PrefetchVirtualMemory(CURRENT_PROCESS, count, entries.cast(), 0);
            assert_eq!(call(0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(call(usize::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(PrefetchVirtualMemory(CURRENT_PROCESS, 1, NULL, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(PrefetchVirtualMemory(NULL, 1, entries.cast(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(PrefetchVirtualMemory(CURRENT_PROCESS, 1, entries.cast(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            entries.write_unaligned([0, PAGE]);
            assert_eq!(call(1), TRUE); // Unmapped ranges are advisory misses.
            entries.add(1).write_unaligned([usize::MAX - 4, 16]);
            assert_eq!(call(2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let base = virtual_alloc(0, 2 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let guard = base + HOST_PAGE;
            let mut old = 0;
            assert_eq!(VirtualProtect(guard as LPVOID, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            entries.write_unaligned([base + 7, 2 * HOST_PAGE - 7]);
            entries.add(1).write_unaligned([base, 0]);
            assert_eq!(call(2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            entries.add(1).write_unaligned([guard, HOST_PAGE]);
            crate::teb::set_last_error(0x1234);
            assert_eq!(call(2), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(query(guard).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            assert_eq!((bytes[0], bytes[33]), (0xce, 0xce));
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn working_set_image_noaccess_retains_only_the_shared_bit() {
        unsafe {
            // A read-only, anonymous mapping models how the loader registers
            // a PE header. No executable mappings are needed for this check.
            let image = libc::mmap(
                NULL, HOST_PAGE, libc::PROT_READ, libc::MAP_ANON | libc::MAP_PRIVATE, -1, 0,
            );
            assert_ne!(image, libc::MAP_FAILED);
            let base = image as usize;
            assert_eq!(image.cast::<u8>().read_volatile(), 0);
            assert_eq!(working_set_attributes(base), 0);
            register_image(base, HOST_PAGE, &[]);
            assert_eq!(working_set_attributes(base + 9), 0x8003 | (PAGE_READONLY as usize) << 4);
            let mut old = 0;
            assert_eq!(VirtualProtect(image, HOST_PAGE, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(old, PAGE_READONLY);
            assert_eq!(working_set_attributes(base), 0x8000);
            unregister_mapped_view(base, HOST_PAGE);
            assert_eq!(libc::munmap(image, HOST_PAGE), 0);
        }
    }

    #[test]
    fn guest_region_snapshot_matches_virtual_query_and_outlives_the_views() {
        unsafe {
            let h = HOST_PAGE;
            let raw = libc::mmap(NULL, 6 * h, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
            assert_ne!(raw, libc::MAP_FAILED);
            let base = raw as usize;
            let neighbor = base + 5 * h;
            let end = neighbor + h;
            let guard = PAGE_READWRITE | PAGE_GUARD;
            // Two adjacent registrations have the same final/initial
            // protection but must remain distinct allocation records.
            register_image(base, 5 * h, &[
                (base, base + h, PAGE_READONLY),
                (base + h, base + 2 * h, PAGE_READONLY),
                (base + 3 * h, base + 4 * h, guard),
            ]);
            vm_lock().set_range(base + 2 * h, base + 3 * h, MEM_RESERVE, 0);
            register_image(neighbor, h, &[]);
            assert_eq!(working_set_attributes(base) & 1, 0);
            let captured: Vec<_> = snapshot_guest_regions().into_iter()
                .filter(|info| (base..end).contains(&info.base_address))
                .collect();
            assert_eq!(captured.len(), 5);
            for record in &captured {
                let current = query(record.base_address).unwrap();
                assert_eq!(record.base_address, current.base_address);
                assert_eq!(record.allocation_base, current.allocation_base);
                assert_eq!(record.region_size, current.region_size);
                assert_eq!(record.state, current.state);
                assert_eq!(record.protect, current.protect);
                assert_eq!(record.ty, MEM_IMAGE);
            }
            assert_eq!(query(base + PAGE).unwrap().region_size, 2 * h - PAGE);
            assert_eq!(working_set_attributes(base) & 1, 0);
            unregister_mapped_view(base, 5 * h);
            unregister_mapped_view(neighbor, h);
            assert_eq!(libc::munmap(raw, 6 * h), 0);
            assert_eq!(captured[0].region_size, 2 * h);
            assert_eq!(captured[1].state, MEM_RESERVE);
            assert_eq!(captured[1].protect, 0);
            assert_eq!(captured[2].protect, guard);
            assert_eq!(captured[3].allocation_base, base);
            assert_eq!(captured[4].allocation_base, neighbor);
        }
    }

    #[test]
    fn short_mapped_views_report_the_final_guest_page_and_remove_it_on_unmap() {
        unsafe {
            let raw = libc::mmap(NULL, 4090, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
            assert_ne!(raw, libc::MAP_FAILED);
            let base = raw as usize;
            register_mapped_view(base, 4090, PAGE_READONLY);
            let info = query(base + 4089).unwrap();
            assert_eq!(info.allocation_base, base);
            assert_eq!(info.base_address, base);
            assert_eq!(info.region_size, PAGE);
            assert_eq!(info.state, MEM_COMMIT);
            assert_eq!(info.protect, PAGE_READONLY);
            assert_eq!(info.ty, MEM_MAPPED);
            let mut native = [0usize; 4];
            assert_eq!(query_virtual_memory_details(
                raw, 3, native.as_mut_ptr().cast(), std::mem::size_of_val(&native), std::ptr::null_mut(),
            ), 0);
            assert_eq!(native[2], PAGE);
            assert_eq!(
                registered_view_pair(base, base + PAGE - 1),
                [Some((base, MEM_MAPPED)); 2],
            );
            assert_eq!(registered_view_pair(0, usize::MAX), [None, None]);
            unregister_mapped_view(base, 4090);
            let vm = vm_lock();
            assert!(vm.alloc_containing(base + PAGE - 1).is_none());
            assert!(vm.segs.range(base..base + PAGE).next().is_none());
            drop(vm);
            assert_eq!(libc::munmap(raw, 4090), 0);
        }
    }

    #[test]
    fn working_set_snapshot_tracks_guest_pages_across_host_batches_and_skips_gaps() {
        unsafe {
            // Only the first and final host pages have been touched. The
            // mapped extent is long enough to cross a residency query batch.
            let bytes = 1024 * 1024 + 5 * HOST_PAGE;
            let raw = libc::mmap(
                NULL, bytes, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0,
            );
            assert_ne!(raw, libc::MAP_FAILED);
            let base = raw as usize;
            raw.cast::<u8>().write_volatile(0x5a);
            raw.cast::<u8>().add(bytes - 1).write_volatile(0x6c);
            register_image(base, bytes, &[]);
            {
                let mut vm = vm_lock();
                // Split at an unaligned section boundary. An empty committed
                // interval has no pages, even if its host page is resident.
                vm.set_range(base + 3, base + 2 * PAGE, MEM_COMMIT, PAGE_READWRITE);
                vm.set_range(base + 2 * PAGE, base + 3 * PAGE, MEM_RESERVE, 0);
                vm.set_range(base + 2 * PAGE, base + 2 * PAGE, MEM_COMMIT, PAGE_READWRITE);
                vm.set_range(base + 3 * PAGE, base + 4 * PAGE, MEM_COMMIT, PAGE_NOACCESS);
                vm.set_range(base + 4 * PAGE, base + 5 * PAGE, MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD);
            }
            assert_eq!(
                registered_view_pair(base + 1, base + 4 * PAGE + 1),
                [Some((base, MEM_IMAGE)); 2],
            );
            let mut pages = Vec::new();
            visit_working_set(|address, flags| {
                if address >= base && address < base + bytes {
                    pages.push((address, flags));
                }
            }).unwrap();
            let expected: Vec<_> = (base..base + bytes).step_by(PAGE)
                .map(|address| (address, working_set_attributes(address)))
                .filter(|(_, flags)| flags & 1 != 0)
                .collect();
            assert_eq!(pages, expected);
            assert_eq!(pages.first().unwrap().0, base);
            assert_eq!(pages.last().unwrap().0, base + bytes - PAGE);
            assert!(pages.iter().all(|(addr, _)| !(base + 2 * PAGE..base + 5 * PAGE).contains(addr)));
            assert_eq!(vm_lock().segs[&(base + 4 * PAGE)].prot, PAGE_READWRITE | PAGE_GUARD);
            unregister_mapped_view(base, bytes);
            assert_eq!(libc::munmap(raw, bytes), 0);
        }
    }

    #[test]
    fn native_flush_limits_unaligned_ranges_to_registered_shared_views() {
        use crate::kernel32::file::{CreateFileMappingW, FlushViewOfFile, MapViewOfFile, UnmapViewOfFile};
        use crate::kernel32::threads::CloseHandle;
        use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER};
        unsafe {
            let len = 2 * HOST_PAGE;
            let file = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, len as u32, std::ptr::null());
            assert!(!file.is_null());
            let shared = MapViewOfFile(file, 2, 0, 0, 0).cast::<u8>(); // FILE_MAP_WRITE
            assert!(!shared.is_null());
            shared.add(HOST_PAGE).write_volatile(0x36);
            let mut args = [0xadu8; 18];
            let addr = args.as_mut_ptr().add(1).cast::<LPCVOID>();
            let size = args.as_mut_ptr().add(9).cast::<usize>();
            addr.write_unaligned(shared.add(HOST_PAGE + 5).cast());
            size.write_unaligned(0);
            assert_eq!(nt_flush_virtual_memory(std::ptr::null_mut(), size), STATUS_ACCESS_VIOLATION);
            assert_eq!(nt_flush_virtual_memory(addr, size), 0);
            assert_eq!(addr.read_unaligned() as usize, shared as usize + HOST_PAGE);
            assert_eq!(size.read_unaligned(), len);
            assert_eq!(nt_flush_virtual_memory(addr, size), STATUS_INVALID_PARAMETER);
            assert_eq!((args[0], args[17]), (0xad, 0xad));
            assert_eq!(FlushViewOfFile(shared.add(HOST_PAGE - 1).cast(), 2), TRUE);
            assert_eq!(FlushViewOfFile(shared.add(HOST_PAGE).cast(), usize::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let copy = MapViewOfFile(file, 1, 0, 0, 0).cast::<u8>(); // FILE_MAP_COPY
            assert!(!copy.is_null());
            copy.add(HOST_PAGE).write_volatile(0x74);
            addr.write_unaligned(copy.cast());
            assert_eq!(nt_flush_virtual_memory(addr, size) as u32, 0xc000_0088);
            assert_eq!(FlushViewOfFile(copy.cast(), len), TRUE);
            assert_eq!(shared.add(HOST_PAGE).read_volatile(), 0x36);
            assert_eq!(UnmapViewOfFile(copy.cast()), TRUE);
            assert_eq!(UnmapViewOfFile(shared.cast()), TRUE);
            assert_eq!(FlushViewOfFile(shared.cast(), 0), FALSE);
            assert_eq!(CloseHandle(file), TRUE);
        }
    }

    #[test]
    fn working_set_shared_file_copies_become_private_on_write() {
        use crate::kernel32::file::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile};
        use crate::kernel32::threads::CloseHandle;
        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, HOST_PAGE as u32, std::ptr::null(),
            );
            assert!(!mapping.is_null());
            const FILE_MAP_WRITE: u32 = 2;
            const FILE_MAP_COPY: u32 = 1;
            let shared = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0).cast::<u8>();
            assert!(!shared.is_null());
            let mut range = [shared as usize + 3, HOST_PAGE - 3];
            assert_eq!(PrefetchVirtualMemory(crate::handles::CURRENT_PROCESS, 1, range.as_mut_ptr().cast(), 0), TRUE);
            shared.write_volatile(0x64);
            let copy = MapViewOfFile(mapping, FILE_MAP_COPY, 0, 0, 0).cast::<u8>();
            assert!(!copy.is_null());
            assert_eq!(copy.read_volatile(), 0x64);
            let shared_flags = 0x8003 | (PAGE_READWRITE as usize) << 4;
            let copy_flags = 1 | (PAGE_WRITECOPY as usize) << 4;
            assert_eq!(working_set_attributes(shared as usize), shared_flags);
            assert_eq!(working_set_attributes(copy as usize), 0x8002 | copy_flags);
            copy.write_volatile(0xab);
            assert_eq!(shared.read_volatile(), 0x64);
            assert_eq!(working_set_attributes(copy as usize), copy_flags);
            assert_eq!(working_set_attributes(shared as usize), shared_flags);
            let mut seen = [0; 2];
            visit_working_set(|addr, flags| {
                if addr == shared as usize {
                    seen[0] = flags;
                } else if addr == copy as usize {
                    seen[1] = flags;
                }
            }).unwrap();
            assert_eq!(seen, [shared_flags, copy_flags]);

            const FILE_MAP_READ: u32 = 4;
            let read = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            assert!(!read.is_null());
            let mut previous = 0xabcd;
            for denied in [PAGE_READWRITE, PAGE_WRITECOPY, PAGE_EXECUTE_READ] {
                assert_eq!(VirtualProtect(read, HOST_PAGE, denied, &mut previous), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(previous, 0xabcd);
                assert_eq!(query(read as usize).unwrap().protect, PAGE_READONLY);
            }
            assert_eq!(VirtualProtect(shared.cast(), HOST_PAGE, PAGE_WRITECOPY, &mut previous), FALSE);
            assert_eq!(VirtualProtect(copy.cast(), HOST_PAGE, PAGE_READWRITE, &mut previous), FALSE);
            assert_eq!(previous, 0xabcd);
            for (ptr, original) in [(shared, PAGE_READWRITE), (copy, PAGE_WRITECOPY)] {
                assert_eq!(VirtualProtect(ptr.cast(), HOST_PAGE, PAGE_READONLY, &mut previous), TRUE);
                assert_eq!(previous, original);
                assert_eq!(VirtualProtect(ptr.cast(), HOST_PAGE, original, &mut previous), TRUE);
                assert_eq!(previous, PAGE_READONLY);
            }
            copy.write_volatile(0xcd);
            assert_eq!(shared.read_volatile(), 0x64);
            assert_eq!(UnmapViewOfFile(read), TRUE);
            assert_eq!(UnmapViewOfFile(copy.cast()), TRUE);
            assert_eq!(UnmapViewOfFile(shared.cast()), TRUE);
            assert_eq!(CloseHandle(mapping), TRUE);
        }
    }

    #[test]
    fn notification_and_heap_records_preserve_inaccessible_siblings() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW};
        unsafe {
            let event = CreateEventW(NULL, FALSE, TRUE, std::ptr::null());
            let heap = HeapCreate(0, 0, 0);
            assert!(!event.is_null() && !heap.is_null());
            let item = HeapAlloc(heap, 0, 37);
            assert!(!item.is_null());
            let p = virtual_alloc(0, HOST_PAGE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let bytes = p as *mut u8;
            std::ptr::write_bytes(bytes, 0xa7, 96);
            bytes.add(9).cast::<u32>().write_unaligned(40);
            let mut old = 0;
            let guard = bytes.add(PAGE);
            assert_eq!(VirtualProtect(guard.cast(), PAGE, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(QueryMemoryResourceNotification(event, guard.cast()), FALSE);
            assert_eq!(QueryMemoryResourceNotification(event, bytes.add(1).cast()), TRUE);
            assert_eq!(HeapSummary(heap, 0, bytes.add(9).cast()), TRUE);
            let mut result = [0; 96];
            assert!(read_guest_io_bytes(bytes, &mut result).is_ok());
            assert_eq!(i32::from_ne_bytes(result[1..5].try_into().unwrap()), TRUE);
            assert_eq!(usize::from_ne_bytes(result[17..25].try_into().unwrap()), 37);
            assert_eq!(&result[13..17], &[0xa7; 4]);
            assert_eq!((result[0], result[5], result[49]), (0xa7, 0xa7, 0xa7));
            assert_eq!(query(guard as usize).unwrap().protect, PAGE_NOACCESS);
            assert_eq!(HeapFree(heap, 0, item), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
            assert_eq!(CloseHandle(event), TRUE);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn memory_notification_polls_events_without_blocking_and_preserves_bad_outputs() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
        unsafe {
            let event = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!event.is_null());
            let mut buf = [0xacu8; 6];
            let state = buf.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(QueryMemoryResourceNotification(NULL, state), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(buf, [0xac; 6]);
            assert_eq!(QueryMemoryResourceNotification(event, state), TRUE);
            assert_eq!(state.read_unaligned(), FALSE);
            assert_eq!(SetEvent(event), TRUE);
            assert_eq!(QueryMemoryResourceNotification(event, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            crate::teb::set_last_error(0x5544);
            assert_eq!(QueryMemoryResourceNotification(event, state), TRUE);
            assert_eq!(state.read_unaligned(), TRUE);
            assert_eq!(crate::teb::last_error(), 0x5544);
            assert_eq!(QueryMemoryResourceNotification(event, state), TRUE);
            assert_eq!(state.read_unaligned(), FALSE);
            assert_eq!((buf[0], buf[5]), (0xac, 0xac));
            assert_eq!(CloseHandle(event), TRUE);
            assert_eq!(QueryMemoryResourceNotification(event, state), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn bad_pointer_variants_respect_width_limits_terminators_and_guards() {
        unsafe {
            assert_eq!(IsBadCodePtr(std::ptr::null()), TRUE);
            assert_eq!(IsBadHugeReadPtr(std::ptr::null(), 0), FALSE);
            assert_eq!(IsBadHugeWritePtr(std::ptr::null_mut(), 0), FALSE);
            assert_eq!(IsBadHugeReadPtr((usize::MAX - 1) as LPCVOID, 3), TRUE);
            assert_eq!(IsBadStringPtrA(std::ptr::null(), 0), TRUE);
            assert_eq!(IsBadStringPtrW(std::ptr::null(), 0), TRUE);
            assert_eq!(IsBadStringPtrW(usize::MAX as LPCWSTR, 1), TRUE);

            let base = virtual_alloc(0, 3 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let ro = base + HOST_PAGE;
            let guard = ro + HOST_PAGE;
            let mut old = 0;
            std::ptr::write_bytes(base as *mut u8, b'!', 2 * HOST_PAGE);
            // UTF-16 NUL at an odd address across a readable page boundary.
            ((ro - 1) as *mut u16).write_unaligned(0);
            assert_eq!(VirtualProtect(ro as LPVOID, HOST_PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(VirtualProtect(guard as LPVOID, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            crate::teb::set_last_error(0x6789);
            assert_eq!(IsBadCodePtr(ro as LPCVOID), FALSE);
            assert_eq!(IsBadCodePtr(guard as LPCVOID), TRUE);
            assert_eq!(IsBadHugeReadPtr((ro - 1) as LPCVOID, 2), FALSE);
            assert_eq!(IsBadHugeWritePtr((ro - 1) as LPVOID, 2), TRUE);
            assert_eq!(IsBadStringPtrA((ro - 8) as LPCSTR, usize::MAX), FALSE);
            assert_eq!(IsBadStringPtrW((ro - 7) as LPCWSTR, usize::MAX), FALSE);
            assert_eq!(IsBadStringPtrW((guard - 3) as LPCWSTR, 1), FALSE);
            assert_eq!(IsBadStringPtrW((guard - 3) as LPCWSTR, 2), TRUE);
            assert_eq!(IsBadStringPtrA((guard - 3) as LPCSTR, 3), FALSE);
            assert_eq!(IsBadStringPtrA((guard - 3) as LPCSTR, 4), TRUE);
            assert_eq!(IsBadStringPtrA(guard as LPCSTR, 0), FALSE);
            assert_eq!(crate::teb::last_error(), 0x6789);
            assert_ne!(query(guard).unwrap().protect & PAGE_GUARD, 0);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn staged_io_does_not_authorize_an_unaligned_denied_section_suffix() {
        if HOST_PAGE == PAGE {
            return;
        }
        unsafe {
            let mapping = libc::mmap(
                NULL, HOST_PAGE, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0,
            );
            assert_ne!(mapping, libc::MAP_FAILED);
            let base = mapping as usize;
            register_image(base, HOST_PAGE, &[
                (base, base + 17, PAGE_READWRITE),
                (base + 17, base + 32, PAGE_NOACCESS),
                (base + 32, base + PAGE, PAGE_READONLY),
            ]);
            let mut old = 0;
            let guard = base + PAGE;
            let guarded = PAGE_READWRITE | PAGE_GUARD;
            assert_eq!(VirtualProtect(guard as LPVOID, PAGE, guarded, &mut old), TRUE);
            for write in [false, true] {
                assert!(guest_io_accessible(base + 3, 14, write));
                assert!(!guest_io_accessible(base + 3, 15, write));
                assert!(!guest_io_accessible(base + 17, 1, write));
            }
            assert!(guest_io_accessible(base + 32, 1, false));
            assert!(!guest_io_accessible(base + 32, 1, true));
            let ptr = (base + 3) as *mut u8;
            let mut bytes = [0xabu8; 15];
            assert_eq!(read_guest_io_bytes(ptr, &mut bytes), Err(libc::EFAULT));
            assert_eq!(bytes, [0xab; 15]);
            assert_eq!(write_guest_io_bytes(ptr, &[0x35; 14]), Ok(()));
            assert_eq!(write_guest_io_bytes(ptr, &[0x67; 15]), Err(libc::EFAULT));
            assert_eq!(write_guest_io_bytes((base + 32) as *mut u8, &[0x91]), Err(libc::EFAULT));
            assert_eq!(read_guest_io_bytes(ptr, &mut bytes[..14]), Ok(()));
            assert_eq!(&bytes[..14], &[0x35; 14]);
            assert_eq!(bytes[14], 0xab);
            assert_eq!(query(guard).unwrap().protect, guarded);
            unregister_mapped_view(base, HOST_PAGE);
            assert_eq!(libc::munmap(mapping, HOST_PAGE), 0);
        }
    }

    #[test]
    fn terminated_snapshots_handle_odd_split_units_guards_and_lossy_decoding() {
        unsafe {
            let base = virtual_alloc(0, 8 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            std::ptr::write_bytes(base as *mut u8, 0x5a, 8 * PAGE);
            let split = base + PAGE - 1;
            let guard = base + 2 * PAGE;
            let empty = base + 4 * PAGE - 1;
            let words = [0xd834u16, 0xdd1e, 0xdc01, 0];
            for (i, w) in words.iter().enumerate() {
                ((split + 2 * i) as *mut u16).write_unaligned(*w);
            }
            (empty as *mut u16).write_unaligned(0);
            let ansi = [b'A', 0xf0, 0x90, b'B', 0xff, 0];
            std::ptr::copy_nonoverlapping(ansi.as_ptr(), base as *mut u8, ansi.len());
            let mut previous = 0;
            let guarded = PAGE_READWRITE | PAGE_GUARD;
            assert_eq!(VirtualProtect(guard as LPVOID, PAGE, guarded, &mut previous), TRUE);
            let too_short = err::ERROR_INSUFFICIENT_BUFFER;
            let denied = err::ERROR_NOACCESS;

            assert_eq!(read_terminated_bytes::<2>(empty, 1), Ok(vec![]));
            assert_eq!(read_terminated_bytes::<2>(empty, 0), Err(too_short));
            assert_eq!(read_terminated_bytes::<1>(empty, 1), Ok(vec![]));
            assert_eq!(read_terminated_bytes::<2>(split, 3), Err(too_short));
            assert_eq!(read_terminated_bytes::<2>(split, 4), Ok(vec![0x34, 0xd8, 0x1e, 0xdd, 1, 0xdc]));
            assert_eq!(read_terminated_text(split, true, usize::MAX).unwrap(), String::from_utf16_lossy(&words[..3]));
            assert_eq!(read_terminated_text(base, false, ansi.len()).unwrap(), String::from_utf8_lossy(&ansi[..5]));
            assert_eq!(read_terminated_bytes::<1>(base, 5), Err(too_short));
            assert_eq!(read_terminated_bytes::<2>(guard - 5, 2), Err(too_short));
            assert_eq!(read_terminated_bytes::<2>(guard - 5, 3), Err(denied));
            assert_eq!(read_terminated_bytes::<1>(guard - 2, 2), Err(too_short));
            assert_eq!(read_terminated_bytes::<1>(guard - 2, 3), Err(denied));
            assert_eq!(read_terminated_bytes::<1>(0, 1), Err(denied));
            assert_eq!(read_terminated_bytes::<2>(usize::MAX, usize::MAX), Err(denied));
            assert_eq!(read_terminated_bytes::<3>(empty, 1), Err(err::ERROR_INVALID_PARAMETER));
            assert_eq!(query(guard).unwrap().protect, guarded);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn terminated_integer_lists_require_a_complete_zero_unit_at_each_page_split() {
        unsafe {
            let p = virtual_alloc(0, 8 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let guard = p + 7 * PAGE;
            let value = 0xff00_0051u32;
            for n in 1..4 {
                let item = p + n * PAGE - n;
                let term = p + (n + 3) * PAGE - n;
                (item as *mut u32).write_unaligned(value);
                ((term - 4) as *mut u32).write_unaligned(value);
            }
            let mut old = 0;
            let guarded = PAGE_GUARD | PAGE_READWRITE;
            assert_eq!(VirtualProtect(guard as LPVOID, PAGE, guarded, &mut old), TRUE);
            for n in 1..4 {
                let item = p + n * PAGE - n;
                let term = p + (n + 3) * PAGE - n;
                let short = err::ERROR_INSUFFICIENT_BUFFER;
                assert_eq!(read_terminated_bytes::<4>(item, 1), Err(short));
                assert_eq!(read_terminated_bytes::<4>(item, 2), Ok(value.to_le_bytes().to_vec()));
                assert_eq!(read_terminated_bytes::<4>(term - 4, 2), Ok(value.to_le_bytes().to_vec()));
                assert_eq!(read_terminated_bytes::<4>(term, 1), Ok(vec![]));
                assert_eq!(read_terminated_bytes::<4>(guard - n, 1), Err(err::ERROR_NOACCESS));
            }
            assert_eq!(read_terminated_bytes::<4>(guard - 4, usize::MAX), Ok(vec![]));
            assert_eq!(query(guard).unwrap().protect, guarded);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn string_probe_reads_only_accessible_guest_subpages_of_a_protected_host_page() {
        if HOST_PAGE == PAGE {
            return;
        }
        unsafe {
            let base = virtual_alloc(0, HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let guard = base + PAGE;
            let mut old = 0;
            std::ptr::write_bytes(base as *mut u8, 0x4c, HOST_PAGE);
            ((guard - 3) as *mut u16).write_unaligned(0);
            ((guard + PAGE) as *mut u8).write(0);
            assert_eq!(VirtualProtect(guard as LPVOID, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            let mut prefix = [0xac; 16];
            assert_eq!(string_page_prefix(guard - 3, &mut prefix), 3);
            assert_eq!(&prefix[..4], &[0, 0, 0x4c, 0xac]);
            assert_eq!(string_page_prefix(guard, &mut prefix), 0);
            assert_eq!(string_page_prefix(usize::MAX, &mut prefix), 0);
            assert_eq!(string_page_prefix(base, &mut []), 0);
            assert_eq!(IsBadStringPtrA(base as LPCSTR, usize::MAX), FALSE);
            assert_eq!(IsBadStringPtrW((base + 1) as LPCWSTR, usize::MAX), FALSE);
            assert_eq!(IsBadStringPtrA((guard - 1) as LPCSTR, 1), FALSE);
            assert_eq!(IsBadStringPtrA((guard - 1) as LPCSTR, 2), TRUE);
            assert_eq!(IsBadStringPtrW((guard - 1) as LPCWSTR, 1), TRUE);
            assert_eq!(IsBadStringPtrA((guard + PAGE) as LPCSTR, 1), FALSE);
            assert_eq!(query(guard).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            assert_eq!(accessible_host_end(base, false), None);
            assert_eq!(working_set_attributes(base), 1 | (PAGE_READWRITE as usize) << 4);
            assert_eq!(working_set_attributes(guard), 0);
            assert_eq!(working_set_attributes(guard + PAGE), 1 | (PAGE_READWRITE as usize) << 4);
            assert_eq!(query(guard).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn memory_entry_points_are_registered_with_their_guest_signatures() {
        let code: unsafe extern "win64" fn(LPCVOID) -> BOOL = IsBadCodePtr;
        let read: unsafe extern "win64" fn(LPCVOID, usize) -> BOOL = IsBadHugeReadPtr;
        let write: unsafe extern "win64" fn(LPVOID, usize) -> BOOL = IsBadHugeWritePtr;
        let ansi: unsafe extern "win64" fn(LPCSTR, usize) -> BOOL = IsBadStringPtrA;
        let wide: unsafe extern "win64" fn(LPCWSTR, usize) -> BOOL = IsBadStringPtrW;
        for (name, ptr) in [
            ("IsBadCodePtr", code as *const ()),
            ("IsBadHugeReadPtr", read as *const ()),
            ("IsBadHugeWritePtr", write as *const ()),
            ("IsBadStringPtrA", ansi as *const ()),
            ("IsBadStringPtrW", wide as *const ()),
        ] {
            assert_eq!(crate::lookup("kernel32.dll", name), Some(ptr), "{name}");
        }
        let init: unsafe extern "win64" fn(LPVOID, u32, *mut *mut u8, *mut u32) -> BOOL = InitializeContext;
        let init2: unsafe extern "win64" fn(LPVOID, u32, *mut *mut u8, *mut u32, u64) -> BOOL = InitializeContext2;
        let copy: unsafe extern "win64" fn(*mut u8, u32, *mut u8) -> BOOL = CopyContext;
        let locate: unsafe extern "win64" fn(*mut u8, u32, *mut u32) -> LPVOID = LocateXStateFeature;
        let set_mask: unsafe extern "win64" fn(*mut u8, u64) -> BOOL = SetXStateFeaturesMask;
        let summary: unsafe extern "win64" fn(HANDLE, u32, LPVOID) -> BOOL = HeapSummary;
        let prefetch: unsafe extern "win64" fn(HANDLE, usize, LPVOID, u32) -> BOOL = PrefetchVirtualMemory;
        let query: unsafe extern "win64" fn(HANDLE, *mut BOOL) -> BOOL = QueryMemoryResourceNotification;
        let heaps: unsafe extern "win64" fn(u32, *mut HANDLE) -> u32 = GetProcessHeaps;
        let discard: unsafe extern "win64" fn(LPVOID, usize) -> u32 = DiscardVirtualMemory;
        let reset: unsafe extern "win64" fn(LPVOID, usize) -> u32 = ResetWriteWatch;
        let watch: unsafe extern "win64" fn(u32, LPVOID, usize, *mut LPVOID, *mut usize, *mut u32) -> u32 = GetWriteWatch;
        for (name, ptr) in [
            ("InitializeContext", init as *const ()),
            ("InitializeContext2", init2 as *const ()),
            ("CopyContext", copy as *const ()),
            ("LocateXStateFeature", locate as *const ()),
            ("SetXStateFeaturesMask", set_mask as *const ()),
            ("HeapSummary", summary as *const ()),
            ("PrefetchVirtualMemory", prefetch as *const ()),
            ("QueryMemoryResourceNotification", query as *const ()),
            ("GetProcessHeaps", heaps as *const ()),
            ("DiscardVirtualMemory", discard as *const ()),
            ("GetWriteWatch", watch as *const ()),
            ("ResetWriteWatch", reset as *const ()),
        ] {
            for dll in ["kernel32.dll", "kernelbase.dll"] {
                assert_eq!(crate::lookup(dll, name), Some(ptr), "{dll}!{name}");
            }
        }
    }

    #[test]
    fn direct_buffer_probe_stops_at_first_denied_byte_without_consuming_guard() {
        unsafe {
            let mut data = [0u8; 5];
            assert_eq!(IsBadReadPtr(std::ptr::null(), 0), FALSE);
            assert_eq!(IsBadWritePtr(std::ptr::null_mut(), 1), TRUE);
            assert_eq!(IsBadWritePtr(data.as_mut_ptr().add(1).cast(), 4), FALSE);
            assert_eq!(inaccessible(usize::MAX - 1, 4, false), Some(usize::MAX - 1));
            let base = virtual_alloc(0, 3 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let ro = base + HOST_PAGE;
            let guard = ro + HOST_PAGE;
            let mut old = 0;
            assert_eq!(VirtualProtect(ro as LPVOID, HOST_PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(VirtualProtect(guard as LPVOID, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            assert_eq!(inaccessible(ro - 3, 4, true), Some(ro));
            assert_eq!(inaccessible(ro - 3, 4, false), None);
            assert_eq!(inaccessible(guard - 3, 4, false), Some(guard));
            assert_eq!(IsBadReadPtr(guard as *const c_void, 1), TRUE);
            assert_ne!(query(guard).unwrap().protect & PAGE_GUARD, 0);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn native_virtual_details_preserve_prefixes_and_report_protected_image_metadata() {
        use crate::ntdll::{
            STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_ADDRESS,
            STATUS_SUCCESS,
        };
        unsafe {
            let image = libc::mmap(
                NULL, HOST_PAGE, libc::PROT_NONE, libc::MAP_ANON | libc::MAP_PRIVATE, -1, 0,
            );
            assert_ne!(image, libc::MAP_FAILED);
            let base = image as usize;
            let target = (base + 7) as LPCVOID;
            register_image(base, HOST_PAGE, &[(base, base + HOST_PAGE, PAGE_NOACCESS)]);
            let mut buf = [0xacu8; 50];
            let mut side = [0xceu8; 10];
            let out = buf.as_mut_ptr().add(1);
            let returned = side.as_mut_ptr().add(1).cast::<usize>();
            let details = |class, len| query_virtual_memory_details(target, class, out.cast(), len, returned);
            for class in [3, 6] {
                assert_eq!(details(class, 23), STATUS_INFO_LENGTH_MISMATCH);
                assert_eq!(
                    query_virtual_memory_details(target, class, image, 24, returned),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(
                    query_virtual_memory_details(target, class, out.cast(), 24, image.cast()),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(buf, [0xac; 50]);
                assert_eq!(side, [0xce; 10]);
            }
            assert_eq!(details(6, 48), STATUS_SUCCESS);
            assert_eq!(returned.read_unaligned(), 24);
            assert_eq!(out.cast::<[usize; 3]>().read_unaligned(), [base, HOST_PAGE, 0]);
            assert_eq!(&buf[25..], &[0xac; 25]);
            assert_eq!(details(3, 24), STATUS_SUCCESS);
            assert_eq!(returned.read_unaligned(), 48);
            assert_eq!(out.cast::<usize>().read_unaligned(), base);
            assert_eq!(out.add(16).cast::<usize>().read_unaligned(), HOST_PAGE);
            assert_eq!(&buf[25..], &[0xac; 25]);
            assert_eq!(details(3, 48), STATUS_SUCCESS);
            assert_eq!(out.add(24).cast::<usize>().read_unaligned(), 0);
            assert_eq!(&buf[33..], &[0xac; 17]);
            assert_eq!((buf[0], side[0], side[9]), (0xac, 0xce, 0xce));
            unregister_mapped_view(base, HOST_PAGE);
            assert_eq!(libc::munmap(image, HOST_PAGE), 0);

            let previous = buf;
            returned.write_unaligned(0xdead);
            assert_eq!(
                query_virtual_memory_details(std::ptr::null(), 3, out.cast(), 48, returned),
                STATUS_INVALID_ADDRESS
            );
            assert_eq!(buf, previous);
            assert_eq!(
                query_virtual_memory_details(std::ptr::null(), 6, out.cast(), 48, returned),
                STATUS_INVALID_ADDRESS
            );
            assert_eq!(out.cast::<[usize; 3]>().read_unaligned(), [0; 3]);
            assert_eq!(returned.read_unaligned(), 0xdead);
        }
    }

    #[test]
    fn virtual_region_reports_whole_reservation_and_private_commit() {
        unsafe {
            let process = crate::handles::CURRENT_PROCESS;
            let p = VirtualAlloc(
                std::ptr::null_mut(),
                GRANULARITY,
                MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!p.is_null());
            let addr = p.cast::<u8>().add(PAGE + 7).cast::<c_void>();
            let mut buf = [0xabu8; 34];
            let out = buf.as_mut_ptr().add(1);
            let mut size = [0xceu8; 10];
            let result = size.as_mut_ptr().add(1).cast::<usize>();
            // A valid reservation without an image has an empty class 6 record.
            let mut image = [usize::MAX; 3];
            assert_eq!(
                query_virtual_memory_details(addr, 6, image.as_mut_ptr().cast(), 24, std::ptr::null_mut()),
                crate::ntdll::STATUS_SUCCESS
            );
            assert_eq!(image, [0; 3]);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 23, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(buf, [0xab; 34]);
            assert_eq!(size, [0xce; 10]);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 24, result),
                TRUE
            );
            assert_eq!(result.read_unaligned(), 48);
            assert_eq!(out.cast::<usize>().read_unaligned(), p as usize);
            assert_eq!(out.add(16).cast::<usize>().read_unaligned(), GRANULARITY);
            assert_eq!(&buf[25..], &[0xab; 9]);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 32, result),
                TRUE
            );
            assert_eq!(out.add(24).cast::<usize>().read_unaligned(), 0);
            assert!(!VirtualAlloc(p, 2 * PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
            let mut old = 0;
            assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(
                QueryVirtualMemoryInformation(process, addr, 0, out.cast(), 32, result),
                TRUE
            );
            let info = out.cast::<RegionInfo>().read_unaligned();
            assert_eq!(info.base, p as usize);
            assert_eq!(info.protection, PAGE_READWRITE);
            assert_eq!(info.size, GRANULARITY);
            assert_eq!(info.commit, 2 * PAGE);
            assert_eq!(
                (buf[0], buf[33], size[0], size[9]),
                (0xab, 0xab, 0xce, 0xce)
            );
            assert_eq!(
                QueryVirtualMemoryInformation(std::ptr::null_mut(), addr, 0, out.cast(), 32, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert_eq!(
                QueryVirtualMemoryInformation(process, std::ptr::null(), 0, out.cast(), 32, result),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
        }
    }

    #[test]
    fn placeholder_replacement_requires_exact_provenance_and_discards_old_data() {
        unsafe {
            let null = std::ptr::null_mut();
            let reserve = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
            let replace = MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER;
            let preserve = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
            let alloc = |base, size, ty, prot| VirtualAlloc2(null, base, size, ty, prot, null, 0);

            assert!(VirtualAlloc(null, GRANULARITY, reserve, PAGE_NOACCESS).is_null());
            assert!(alloc(null, GRANULARITY, reserve, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let ordinary = VirtualAlloc(null, GRANULARITY, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!ordinary.is_null());
            ordinary.cast::<u32>().write_unaligned(0xfee1_dead);
            assert!(alloc(ordinary, GRANULARITY, replace, PAGE_READONLY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ordinary, GRANULARITY, preserve), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(query(ordinary as usize).unwrap().protect, PAGE_READWRITE);
            assert_eq!(ordinary.cast::<u32>().read_unaligned(), 0xfee1_dead);
            assert_eq!(VirtualFree(ordinary, 0, MEM_RELEASE), TRUE);
            assert!(alloc(ordinary, GRANULARITY, replace, PAGE_READWRITE).is_null());

            let base = alloc(null, GRANULARITY, reserve, PAGE_NOACCESS);
            assert!(!base.is_null());
            assert!(alloc(base, GRANULARITY, MEM_COMMIT, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert!(alloc(base, HOST_PAGE, replace, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            let tail = base.cast::<u8>().add(HOST_PAGE).cast();
            assert!(alloc(tail, GRANULARITY - HOST_PAGE, replace, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(alloc(base, GRANULARITY, replace, PAGE_READWRITE), base);
            base.cast::<u32>().write_unaligned(0xabcd_1234);
            assert!(alloc(base, GRANULARITY, replace, PAGE_READONLY).is_null());
            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), FALSE);
            assert_eq!(base.cast::<u32>().read_unaligned(), 0xabcd_1234);
            assert_eq!(VirtualFree(base, GRANULARITY, preserve), TRUE);
            let info = query(base as usize).unwrap();
            assert_eq!((info.state, info.allocation_protect, info.region_size),
                (MEM_RESERVE, PAGE_NOACCESS, GRANULARITY));
            assert_eq!(alloc(base, GRANULARITY, replace, PAGE_READONLY), base);
            assert_eq!(base.cast::<u32>().read_unaligned(), 0);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn coalescing_requires_adjacent_whole_free_placeholders() {
        unsafe {
            let null = std::ptr::null_mut();
            let base = VirtualAlloc2(null, null, GRANULARITY,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, null, 0);
            assert!(!base.is_null());
            let preserve = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
            let coalesce = MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS;
            let tail = base.cast::<u8>().add(HOST_PAGE).cast::<c_void>();
            let tail_len = GRANULARITY - HOST_PAGE;
            assert_eq!(VirtualFree(base, GRANULARITY, preserve), FALSE);
            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), TRUE);
            assert_eq!(query(base as usize).unwrap().region_size, HOST_PAGE);
            assert_eq!(query(tail as usize).unwrap().region_size, tail_len);
            assert_eq!(VirtualFree(base, HOST_PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY - PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY + PAGE, coalesce), FALSE);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), TRUE);
            assert_eq!(query(base as usize).unwrap().region_size, GRANULARITY);

            assert_eq!(VirtualFree(base, HOST_PAGE, preserve), TRUE);
            assert_eq!(VirtualAlloc2(null, tail, tail_len,
                MEM_RESERVE | MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, null, 0), tail);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), FALSE);
            assert_eq!(VirtualFree(tail, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(base, GRANULARITY, coalesce), FALSE);
            assert_eq!(query(base as usize).unwrap().region_size, HOST_PAGE);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn oversized_alignment_reserves_just_the_owned_guest_extent() {
        unsafe {
            for alignment in [1 << 22, 1 << 26, 1 << 30] {
                let req = MemAddressRequirements { alignment, ..Default::default() };
                let param = MemExtendedParameter { ty_flags: 1, value: std::ptr::addr_of!(req) as u64 };
                let result = virtual_alloc_extended(
                    0, PAGE, MEM_RESERVE, PAGE_READWRITE, std::ptr::addr_of!(param).cast(), 1,
                );
                let (ptr, base, len) = result.unwrap();
                assert_eq!(ptr, base);
                assert_eq!(base % alignment, 0);
                assert_eq!(len, PAGE);
                assert_eq!(query(base).unwrap().region_size, PAGE);
                assert_eq!(accessible_host_end(base, false), None);
                assert_eq!(virtual_alloc(base, PAGE, MEM_COMMIT, PAGE_READWRITE), Ok(base));
                let byte = base as *mut u8;
                assert_eq!(byte.read_volatile(), 0);
                byte.write_volatile(0x73);
                assert_eq!(byte.read_volatile(), 0x73);
                virtual_free(base, 0, MEM_RELEASE).unwrap();
            }
        }
    }

    #[test]
    fn extended_allocation_respects_inclusive_limits_and_never_replaces_an_occupied_page() {
        unsafe {
            // Leave two allocation-granularity slots between owned guards.
            let g = GRANULARITY;
            let outer = reserve_aligned(0, 4 * g, 2 * g).unwrap();
            let low = outer + g;
            let top = outer + 2 * g;
            assert_eq!(libc::munmap(low as LPVOID, 2 * g), 0);
            let mut req = MemAddressRequirements {
                lowest_starting_address: low,
                highest_ending_address: top + PAGE - 1,
                alignment: 2 * g,
            };
            let mut param = MemExtendedParameter { ty_flags: 1, value: std::ptr::addr_of_mut!(req) as u64 };
            let descriptor = std::ptr::addr_of_mut!(param).cast();
            let flags = MEM_RESERVE | MEM_COMMIT;
            let alloc = |base, len, mode| VirtualAlloc2(NULL, base, len, mode, PAGE_READWRITE, descriptor, 1);
            // The only aligned slot has room for exactly one guest page.
            assert!(alloc(NULL, 2 * PAGE, flags).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            let p = alloc(NULL, PAGE, flags | MEM_TOP_DOWN);
            assert_eq!(p as usize, top);
            p.cast::<u32>().write_unaligned(0x12ab_98cd);
            assert!(alloc(NULL, PAGE, flags).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert!(alloc(p, PAGE, MEM_COMMIT).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x12ab_98cd);

            std::ptr::addr_of_mut!(req.alignment).write_unaligned(g);
            let q = alloc(NULL, PAGE, flags);
            assert_eq!(q as usize, low);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(q, 0, MEM_RELEASE), TRUE);
            assert_eq!(libc::munmap(outer as LPVOID, g), 0);
            assert_eq!(libc::munmap((outer + 3 * g) as LPVOID, g), 0);
        }
    }

    #[test]
    fn extended_inputs_are_checked_at_both_levels_and_can_use_a_readable_guard_sibling() {
        unsafe {
            let g = GRANULARITY;
            let flags = MEM_RESERVE | MEM_COMMIT;
            let base = virtual_alloc(0, 4 * PAGE, flags, PAGE_READWRITE).unwrap();
            let req = (base + 1) as *mut MemAddressRequirements;
            let param = (base + 65) as *mut MemExtendedParameter;
            let guard = base + PAGE;
            let invalid = Err(err::ERROR_INVALID_PARAMETER);
            let denied = Err(err::ERROR_NOACCESS);
            param.write_unaligned(MemExtendedParameter { ty_flags: 1, value: req as u64 });
            for (low, high, align) in [
                (g + PAGE, 0, 0), (g, g - 1, 0), (0, g, 0), (0, g - 2, 0),
                (0, MAX_USER + PAGE, 0), (MAX_USER + 1, 0, 0), (0, 0, g / 2), (0, 0, 3 * g),
            ] {
                req.write_unaligned(MemAddressRequirements {
                    lowest_starting_address: low,
                    highest_ending_address: high,
                    alignment: align,
                });
                assert_eq!(parse_extended_alignment(param.cast(), 1), invalid);
            }
            req.write_unaligned(MemAddressRequirements { alignment: 2 * g, ..Default::default() });
            let mut old = 0;
            let guarded = PAGE_READWRITE | PAGE_GUARD;
            assert_eq!(VirtualProtect(guard as LPVOID, PAGE, guarded, &mut old), TRUE);
            assert_eq!(parse_extended_alignment(param.cast(), 1), Ok(2 * g));
            assert_eq!(parse_extended_alignment((guard - 1) as LPCVOID, 1), denied);
            let mut nested = MemExtendedParameter { ty_flags: 1, value: (guard - 1) as u64 };
            assert_eq!(parse_extended_alignment(std::ptr::addr_of!(nested).cast(), 1), denied);
            assert_eq!(query(guard).unwrap().protect, guarded);
            for unsupported in [0, 3, 4, 5, 6, 7, 32] {
                nested = MemExtendedParameter { ty_flags: unsupported, value: 1 };
                assert_eq!(parse_extended_alignment(std::ptr::addr_of!(nested).cast(), 1), invalid);
            }
            assert_eq!(parse_extended_alignment(usize::MAX as LPCVOID, 1), denied);
            assert_eq!(parse_extended_alignment(usize::MAX as LPCVOID, 7), invalid);
            assert_eq!(parse_extended_alignment(usize::MAX as LPCVOID, 0), Ok(g));
            assert!(VirtualAlloc(NULL, PAGE, flags | 0x0040_0000 /* MEM_PHYSICAL */, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn extended_parameters_validate_unaligned_requirements_and_duplicates() {
        unsafe {
            let mut req_raw = [0u8; 25];
            let req = req_raw.as_mut_ptr().add(1).cast::<MemAddressRequirements>();
            let mut params_raw = [0u8; 33];
            let params = params_raw
                .as_mut_ptr()
                .add(1)
                .cast::<MemExtendedParameter>();
            req.write_unaligned(MemAddressRequirements {
                lowest_starting_address: 0,
                highest_ending_address: 0,
                alignment: 2 * GRANULARITY,
            });
            let descriptor = MemExtendedParameter {
                ty_flags: 1,
                value: req as u64,
            };
            params.write_unaligned(descriptor);
            params.add(1).write_unaligned(descriptor);
            assert_eq!(
                parse_extended_alignment(params.cast(), 1),
                Ok(2 * GRANULARITY)
            );
            assert_eq!(
                parse_extended_alignment(params.cast(), 2),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                parse_extended_alignment(std::ptr::null(), 1),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            params.add(1).write_unaligned(MemExtendedParameter {
                ty_flags: 2,
                value: 0,
            });
            let p = VirtualAlloc2FromApp(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GRANULARITY,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
                params.cast(),
                2,
            );
            assert!(!p.is_null());
            assert_eq!(p as usize % (2 * GRANULARITY), 0);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            params.write_unaligned(MemExtendedParameter {
                ty_flags: 1,
                value: 0,
            });
            assert_eq!(
                parse_extended_alignment(params.cast(), 1),
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
    }

    #[test]
    fn local_heap_user_info_survives_promotion_resize_and_discard() {
        unsafe fn check_tag(data: HANDLE, expected: HANDLE) {
            let mut user = std::ptr::null_mut();
            let mut flags = 0;
            assert_eq!(crate::ntdll::RtlGetUserInfoHeap(GetProcessHeap(), 0, data, &mut user, &mut flags), 1);
            assert_eq!((user, flags), (expected, 0x200));
            assert_eq!(LocalHandle(data), expected);
        }
        unsafe {
            let fixed = LocalAlloc(LMEM_ZEROINIT, 31);
            assert!(!fixed.is_null());
            check_tag(fixed, fixed);
            assert_eq!(LocalReAlloc(fixed, 17, 0), fixed);
            check_tag(fixed, fixed);
            let handle = GlobalReAlloc(fixed, 0, LMEM_MOVEABLE | LMEM_MODIFY);
            assert!(!handle.is_null() && handle != fixed);
            check_tag(fixed, handle);

            let sentinel = 0x1234usize as HANDLE;
            assert_eq!(crate::ntdll::RtlSetUserValueHeap(GetProcessHeap(), 0, fixed, sentinel), 1);
            assert_eq!(GlobalHandle(fixed), sentinel);
            // The mutable user value must never take ownership of a block.
            assert_eq!(GlobalLock(handle), fixed);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert_eq!(GlobalReAlloc(handle, 97, LMEM_MOVEABLE | LMEM_ZEROINIT), handle);
            let resized = GlobalLock(handle);
            assert!(!resized.is_null());
            check_tag(resized, handle);
            assert_eq!(std::slice::from_raw_parts(resized.cast::<u8>(), 97), &[0; 97]);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert_eq!(GlobalReAlloc(handle, 0, LMEM_MOVEABLE), handle);
            assert_eq!(LocalReAlloc(handle, 21, 0), handle);
            let restored = LocalLock(handle);
            check_tag(restored, handle);
            assert_eq!(LocalUnlock(handle), FALSE);
            assert!(LocalFree(handle).is_null());

            let movable = GlobalAlloc(LMEM_MOVEABLE, 19);
            assert!(!movable.is_null());
            let data = GlobalLock(movable);
            check_tag(data, movable);
            assert_eq!(GlobalUnlock(movable), FALSE);
            assert!(GlobalFree(movable).is_null());
        }
    }

    #[test]
    fn explicit_process_heap_lock_precedes_the_movable_table() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        use std::time::Duration;
        unsafe {
            let process = GetProcessHeap();
            let block = GlobalAlloc(LMEM_MOVEABLE, 29);
            assert!(!block.is_null());
            assert_eq!(HeapLock(process), TRUE);
            // Same-thread operations remain recursive.
            let data = GlobalLock(block);
            assert!(!data.is_null());
            assert_eq!(LocalSize(block), 29);
            assert_eq!(LocalHandle(data), block);
            assert_eq!(GlobalFlags(block), 1);
            assert_eq!(GlobalUnlock(block), FALSE);
            let (ready_tx, ready_rx) = channel();
            let (done_tx, done_rx) = channel();
            let raw = block as usize;
            let worker = std::thread::spawn(move || {
                ready_tx.send(()).unwrap();
                done_tx.send(GlobalSize(raw as HANDLE)).unwrap();
            });
            let ready = ready_rx.recv_timeout(Duration::from_secs(5));
            let blocked = done_rx.recv_timeout(Duration::from_millis(30));
            let unlocked = HeapUnlock(process);
            assert!(ready.is_ok());
            assert_eq!(unlocked, TRUE);
            assert_eq!(blocked, Err(RecvTimeoutError::Timeout));
            assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)), Ok(29));
            worker.join().unwrap();
            assert!(GlobalFree(block).is_null());
        }
    }

    #[test]
    fn local_handle_accepts_process_blocks_and_never_frees_a_private_heap_block() {
        unsafe {
            let process = GetProcessHeap();
            let ordinary = HeapAlloc(process, 0, 20);
            assert!(!ordinary.is_null());
            assert_eq!(GlobalHandle(ordinary), ordinary);
            assert!(LocalFree(ordinary).is_null());

            let private = HeapCreate(0, 0, 0);
            let block = HeapAlloc(private, 0, 23);
            assert!(!private.is_null() && !block.is_null());
            assert!(!is_global_handle(block));
            assert!(GlobalHandle(block).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(LocalFree(block), block);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(LocalReAlloc(block, 42, LMEM_MOVEABLE).is_null());
            assert_eq!(HeapSize(private, 0, block), 23);
            assert_eq!(HeapFree(private, 0, block), TRUE);
            assert_eq!(HeapDestroy(private), TRUE);
        }
    }

    #[test]
    fn movable_handles_survive_resize_and_discard() {
        unsafe {
            let flags = LMEM_MOVEABLE | LMEM_ZEROINIT;
            let handle = GlobalAlloc(flags | GMEM_DISCARDABLE | GMEM_DDESHARE, 7);
            assert_eq!(handle as usize & 15, 8);
            assert!(is_global_handle(handle));
            let p = GlobalLock(handle).cast::<u8>();
            assert!(!p.is_null());
            assert_ne!(handle, p.cast());
            assert_eq!(handle.cast::<usize>().read_unaligned(), p as usize);
            assert_eq!(handle.cast::<usize>().sub(1).read_unaligned(), 0x18007);
            assert_eq!(GlobalHandle(p.cast()), handle);
            assert_eq!(LocalHandle(p.cast()), handle);
            assert!(GlobalHandle(p.add(1).cast()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GlobalFlags(handle), GMEM_DISCARDABLE | GMEM_DDESHARE | 1);
            assert_eq!(LocalFlags(handle), LMEM_DISCARDABLE | GMEM_DDESHARE | 1);
            assert_eq!(std::slice::from_raw_parts(p, 7), &[0; 7]);
            p.write(0x23);
            assert_eq!(LocalLock(handle), p.cast());
            assert_eq!(GlobalUnlock(handle), TRUE);
            crate::teb::set_last_error(0x1234);
            assert!(GlobalReAlloc(handle, 0, flags).is_null());
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(LocalUnlock(handle), FALSE);
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOCKED);
            assert_eq!(GlobalReAlloc(handle, 8192, flags), handle);
            assert_eq!(GlobalSize(handle), 8192);
            let resized = GlobalWire(handle).cast::<u8>();
            assert_eq!(resized.read(), 0x23);
            assert!(std::slice::from_raw_parts(resized.add(7), 8192 - 7)
                .iter()
                .all(|&b| b == 0));
            assert_eq!(GlobalHandle(resized.cast()), handle);
            assert_eq!(GlobalUnWire(handle), FALSE);
            assert!(GlobalReAlloc(handle, usize::MAX, flags).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(GlobalSize(handle), 8192);
            assert_eq!(GlobalReAlloc(handle, 0, flags), handle);
            assert_eq!(GlobalSize(handle), 0);
            assert_eq!(handle.cast::<usize>().read_unaligned(), 0);
            assert_eq!(
                GlobalFlags(handle),
                GMEM_DISCARDABLE | GMEM_DDESHARE | GMEM_DISCARDED
            );
            assert!(LocalLock(handle).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_DISCARDED);
            assert_eq!(LocalReAlloc(handle, 4, LMEM_ZEROINIT), handle);
            assert_eq!(LocalSize(handle), 4);
            assert_eq!(LocalLock(handle).cast::<u32>().read_unaligned(), 0);
            LocalUnlock(handle);
            assert!(LocalFree(handle).is_null());
            assert_eq!(GlobalFlags(handle), GMEM_INVALID_HANDLE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GlobalFree(handle), handle);
            assert!(!is_global_handle(handle));
        }
    }

    #[test]
    fn fixed_local_and_global_zero_length_and_modify() {
        unsafe {
            let local = LocalAlloc(0, 0);
            let global = GlobalAlloc(0, 0);
            assert!(!local.is_null() && !global.is_null());
            assert_eq!(LocalSize(local), 0);
            assert_eq!(GlobalSize(global), 1);
            assert_eq!(LocalLock(local), local);
            assert_eq!(GlobalLock(global), global);
            assert_eq!(GlobalFlags(global), 0);
            assert_eq!(GlobalUnlock(global), TRUE);
            assert_eq!(LocalUnlock(local), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOCKED);
            let modify = LMEM_MODIFY | LMEM_MOVEABLE;
            assert_eq!(LocalReAlloc(local, 37, modify), local);
            assert_eq!(GlobalHandle(local), local);
            assert!(LocalFree(local).is_null());
            global.cast::<u8>().write(41);
            let handle = GlobalReAlloc(global, 37, modify);
            assert!(!handle.is_null());
            assert_ne!(handle, global);
            assert_eq!(GlobalSize(handle), 1);
            assert_eq!(GlobalHandle(global), handle);
            assert_eq!(GlobalLock(handle), global);
            assert_eq!(global.cast::<u8>().read(), 41);
            assert_eq!(GlobalUnlock(handle), FALSE);
            assert!(GlobalReAlloc(handle, 0, GMEM_DISCARDABLE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                LocalReAlloc(handle, 0, LMEM_MODIFY | GMEM_DISCARDABLE),
                handle
            );
            assert_eq!(LocalFlags(handle), LMEM_DISCARDABLE);
            assert!(GlobalFree(handle).is_null());
            assert!(GlobalHandle(std::ptr::null()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(GlobalAlloc(LMEM_MOVEABLE, usize::MAX).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
        }
    }

    #[test]
    fn opaque_memory_handles_at_a_protected_page_boundary_are_rejected() {
        unsafe {
            let base = virtual_alloc(0, 2 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            let mut old = 0;
            assert_eq!(VirtualProtect(base as LPVOID, HOST_PAGE, PAGE_NOACCESS, &mut old), TRUE);
            let p = (base + HOST_PAGE) as HANDLE;
            assert_eq!(heap::size(p), None);
            assert!(!is_global_handle(p));
            assert!(GlobalHandle(p).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(LocalLock(p).is_null());
            assert_eq!(GlobalSize(p), 0);
            assert_eq!(LocalFree(p), p);
            assert_eq!(VirtualFree(base as LPVOID, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn movable_locks_saturate_and_invalid_handles_are_rejected() {
        unsafe {
            let handle = LocalAlloc(LMEM_MOVEABLE, 0);
            assert!(is_global_handle(handle));
            assert_eq!(LocalFlags(handle), GMEM_DISCARDED);
            assert!(LocalLock(handle).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_DISCARDED);
            assert_eq!(LocalReAlloc(handle, 23, 0), handle);
            for _ in 0..300 {
                GlobalFix(handle);
            }
            assert_eq!(GlobalFlags(handle), 255);
            assert!(LocalReAlloc(handle, 0, LMEM_MOVEABLE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for _ in 0..255 {
                GlobalUnfix(handle);
            }
            assert_eq!(GlobalFlags(handle), 0);
            assert!(GlobalFree(handle).is_null());
            for invalid in [1usize as HANDLE, handle, usize::MAX as HANDLE] {
                assert!(GlobalLock(invalid).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(LocalFlags(invalid), GMEM_INVALID_HANDLE);
                assert_eq!(GlobalSize(invalid), 0);
                assert!(GlobalReAlloc(invalid, 8, LMEM_MOVEABLE).is_null());
                assert_eq!(GlobalFree(invalid), invalid);
            }
        }
    }

    #[test]
    fn movable_locks_are_counted_across_threads() {
        unsafe {
            let handle = GlobalAlloc(LMEM_MOVEABLE, 8);
            let addr = handle as usize;
            let barrier = std::sync::Barrier::new(5);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        let data = GlobalLock(addr as HANDLE);
                        assert!(!data.is_null());
                        assert_eq!(GlobalHandle(data), addr as HANDLE);
                        barrier.wait();
                        barrier.wait();
                        GlobalUnlock(addr as HANDLE);
                    });
                }
                barrier.wait();
                let locks = GlobalFlags(handle);
                barrier.wait();
                assert_eq!(locks, 4);
            });
            assert_eq!(GlobalFlags(handle), 0);
            assert!(GlobalFree(handle).is_null());
        }
    }

    #[test]
    fn app_allocations_and_numa_use_the_tracked_vm() {
        unsafe {
            let null = std::ptr::null_mut();
            let flags = MEM_RESERVE | MEM_COMMIT;
            for protection in [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY] {
                assert!(VirtualAllocFromApp(null, PAGE, flags, protection).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert!(VirtualAlloc2FromApp(null, null, PAGE, flags, protection | PAGE_GUARD, null, 0).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            let p = VirtualAllocFromApp(null, HOST_PAGE, flags, PAGE_READWRITE);
            assert!(!p.is_null());
            let mut raw = [0xa5u8; 6];
            let old = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(VirtualProtectFromApp(p, HOST_PAGE, PAGE_READONLY, old), TRUE);
            assert_eq!(old.read_unaligned(), PAGE_READWRITE);
            assert_eq!(query(p as usize).unwrap().protect, PAGE_READONLY);
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            let p = VirtualAlloc2FromApp(null, null, PAGE, flags, PAGE_READWRITE, null, 0);
            assert!(!p.is_null());
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert!(VirtualAllocExNuma(null, null, PAGE, flags, PAGE_READWRITE, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let p = VirtualAllocExNuma(crate::handles::CURRENT_PROCESS, null, PAGE, flags, PAGE_READWRITE, 7);
            assert!(!p.is_null());
            assert_eq!(query(p as usize).unwrap().state, MEM_COMMIT);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn reserve_commit_decommit() {
        unsafe {
            let p = virtual_alloc(0, 0x40000, MEM_RESERVE, PAGE_NOACCESS).unwrap();
            assert_eq!(p % GRANULARITY, 0);
            let q = query(p).unwrap();
            assert_eq!(q.state, MEM_RESERVE);
            assert_eq!(q.region_size, 0x40000);
            virtual_alloc(p + 0x1000, 0x2000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            *((p + 0x1000) as *mut u32) = 0xabcd;
            let q = query(p + 0x1000).unwrap();
            assert_eq!((q.state, q.protect, q.region_size, q.allocation_base), (MEM_COMMIT, PAGE_READWRITE, 0x2000, p));
            virtual_free(p + 0x1000, 0x1000, MEM_DECOMMIT).unwrap();
            virtual_alloc(p + 0x1000, 0x1000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            assert_eq!(*((p + 0x1000) as *mut u32), 0);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
            assert!(virtual_free(p, 0, MEM_RELEASE).is_err());
        }
    }

    #[test]
    fn owned_data_reservations_require_fresh_commits_and_keep_existing_protections() {
        unsafe {
            let h = HOST_PAGE;
            let invalid = err::ERROR_INVALID_PARAMETER;
            let stale = err::ERROR_INVALID_ADDRESS;
            assert_eq!(reserve_guest_owned(0), Err(invalid));
            let token = reserve_guest_owned(3 * h - 1).unwrap();
            let p = token.base();
            assert_eq!(token.size(), 3 * h);
            assert_eq!(query(p).unwrap().state, MEM_RESERVE);
            assert_eq!(token.with_writable(0, 1, || true), None);
            assert_eq!(token.commit(1, PAGE), Err(invalid));
            assert_eq!(token.commit(0, PAGE - 1), Err(invalid));
            assert_eq!(token.commit(3 * h, PAGE), Err(invalid));
            assert_eq!(token.commit(h, 2 * h), Ok(()));
            let tail = (p + 2 * h + 1) as *mut u32;
            assert_eq!(token.with_writable(2 * h + 1, 4, || tail.write_unaligned(0x1234)), Some(()));
            assert_eq!(token.commit(0, h + PAGE), Err(stale));
            assert_eq!(query(p).unwrap().state, MEM_RESERVE);
            let mut old = 0;
            assert_eq!(VirtualProtect((p + h) as LPVOID, PAGE, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(token.commit(h, PAGE), Err(stale));
            assert_eq!(query(p + h).unwrap().protect, PAGE_NOACCESS);
            assert_eq!(token.with_writable(h, 1, || true), None);
            assert_eq!(token.with_writable(3 * h - 1, 2, || true), None);
            assert_eq!(token.with_writable(usize::MAX, 2, || true), None);
            assert_eq!(tail.read_unaligned(), 0x1234);
            release_guest_owned(token).unwrap();
            assert_eq!(release_guest_owned(token), Err(stale));
        }
    }

    #[test]
    fn owned_tokens_do_not_touch_a_new_reservation_reusing_the_same_base() {
        unsafe {
            let len = 2 * HOST_PAGE;
            let stale = err::ERROR_INVALID_ADDRESS;
            let token = reserve_guest_owned(len).unwrap();
            let p = token.base();
            token.commit(0, len).unwrap();
            virtual_free(p, 0, MEM_RELEASE).unwrap();
            assert_eq!(virtual_alloc(p, len, MEM_RESERVE, PAGE_READWRITE), Ok(p));
            assert_eq!(virtual_alloc(p, PAGE, MEM_COMMIT, PAGE_READWRITE), Ok(p));
            let live = (p + 1) as *mut u32;
            live.write_unaligned(0x6789);
            assert_eq!(token.commit(HOST_PAGE, PAGE), Err(stale));
            assert_eq!(token.with_writable(1, 4, || live.write_unaligned(0)), None);
            assert_eq!(release_guest_owned(token), Err(stale));
            assert_eq!(query(p + HOST_PAGE).unwrap().state, MEM_RESERVE);
            assert_eq!(live.read_unaligned(), 0x6789);
            virtual_free(p, 0, MEM_RELEASE).unwrap();

            let partial = reserve_guest_owned(len).unwrap();
            partial.commit(0, len).unwrap();
            virtual_free(partial.base() + HOST_PAGE, HOST_PAGE, MEM_RELEASE).unwrap();
            assert_eq!(release_guest_owned(partial), Err(stale));
            assert_eq!(partial.with_writable(0, 1, || true), None);
            virtual_free(partial.base(), 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn private_rw_ranges_require_direct_access_to_each_original_private_span() {
        unsafe {
            let alloc = MEM_COMMIT | MEM_RESERVE;
            let p = virtual_alloc(0, HOST_PAGE, alloc, PAGE_READWRITE).unwrap();
            let src = (p + 1) as *mut u32;
            let dst = (p + HOST_PAGE - 5) as *mut u32;
            src.write_unaligned(0x13579bdf);
            dst.write_unaligned(0);
            let spans = [(src as usize, 4), (dst as usize, 4)];
            assert_eq!(with_private_rw_ranges(&spans, || {
                dst.write_unaligned(src.read_unaligned());
            }), Some(()));
            assert_eq!(dst.read_unaligned(), 0x13579bdf);
            for invalid in [(p, 0), (p + HOST_PAGE - 1, 2), (0, 1), (usize::MAX, 2)] {
                assert_eq!(with_private_rw_ranges(&[spans[0], invalid], || true), None);
            }
            assert_eq!(with_private_rw_ranges(&[], || true), None);

            let mut old = 0;
            let last = (p + HOST_PAGE - PAGE) as LPVOID;
            assert_eq!(VirtualProtect(last, PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(with_private_rw_ranges(&spans, || true), None);
            assert_eq!(VirtualProtect(last, PAGE, PAGE_GUARD | PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(with_private_rw_ranges(&spans[..1], || true), None);
            assert_eq!(query(last as usize).unwrap().protect, PAGE_GUARD | PAGE_READWRITE);
            virtual_free(p, 0, MEM_RELEASE).unwrap();

            // Changing an originally read-only region to writable or dirtying
            // a write-watched page must not make either eligible for direct I/O.
            for (flags, prot) in [(alloc, PAGE_READONLY), (alloc | MEM_WRITE_WATCH, PAGE_READWRITE)] {
                let p = virtual_alloc(0, HOST_PAGE, flags, prot).unwrap();
                if prot == PAGE_READONLY {
                    assert_eq!(VirtualProtect(p as LPVOID, HOST_PAGE, PAGE_READWRITE, &mut old), TRUE);
                } else {
                    assert!(write_guest_io_bytes(p as *mut u8, &[1]).is_ok());
                }
                assert_eq!(with_private_rw_ranges(&[(p, 1)], || true), None);
                virtual_free(p, 0, MEM_RELEASE).unwrap();
            }
        }
    }

    #[test]
    fn lock_validation_never_pins_an_invalid_or_inaccessible_page() {
        use crate::ntdll::{STATUS_ACCESS_DENIED, STATUS_INVALID_PARAMETER};
        unsafe {
            let p = virtual_alloc(0, HOST_PAGE, MEM_RESERVE, PAGE_NOACCESS).unwrap();
            for (address, len, flags) in [(0, 1, 1), (p, 0, 1), (usize::MAX, 2, 1), (p, 1, 0), (p, 1, 3)] {
                assert_eq!(nt_lock_virtual_memory(address, len, flags, true), Err(STATUS_INVALID_PARAMETER));
            }
            assert_eq!(nt_lock_virtual_memory(p + 1, 1, 1, true), Err(STATUS_ACCESS_DENIED));
            virtual_alloc(p, HOST_PAGE, MEM_COMMIT, PAGE_READWRITE).unwrap();
            assert_eq!(nt_lock_virtual_memory(p + 1, HOST_PAGE, 1, true), Err(STATUS_ACCESS_DENIED));
            assert_eq!(nt_lock_virtual_memory(p + 1, 1, 1, false), Err(STATUS_NOT_LOCKED));
            assert_eq!(VirtualUnlock(p as LPVOID, 1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOCKED);
            let mut old = 0;
            for prot in [PAGE_NOACCESS, PAGE_READWRITE | PAGE_GUARD] {
                assert_eq!(VirtualProtect(p as LPVOID, PAGE, prot, &mut old), TRUE);
                assert_eq!(VirtualLock(p as LPVOID, 1), FALSE);
                assert_eq!(query(p).unwrap().protect, prot);
                if HOST_PAGE > PAGE {
                    assert_eq!(nt_lock_virtual_memory(p + PAGE, 1, 1, true), Err(STATUS_ACCESS_DENIED));
                }
            }
            assert!(!vm_lock().has_lock(p, p + HOST_PAGE));
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn lock_coverage_tracks_guest_owners_and_reports_only_unpinned_host_spans() {
        // Exercise sparse windows and host siblings without pinning memory.
        let h = HOST_PAGE;
        let mut vm = VmState::default();
        VmState::insert_interval(&mut vm.locked, h, h + PAGE);
        VmState::insert_interval(&mut vm.locked, 2 * h - PAGE, 2 * h);
        VmState::insert_interval(&mut vm.locked, 4 * h, 5 * h);
        let wide = 1usize << 40;
        assert_eq!(vm.unlocked_hosts(0, wide), [(5 * h, wide), (2 * h, 4 * h), (0, h)]);
        assert!(vm.unlocked_hosts(h, 2 * h).is_empty());
        assert_eq!(vm.locked_flag(h), 1 << 22);
        assert_eq!(vm.locked_flag(2 * h), 0);
        if h > PAGE {
            VmState::remove_interval(&mut vm.locked, h, h + PAGE);
            assert_eq!(vm.locked_flag(h), 0);
            assert_eq!(vm.locked_flag(2 * h - PAGE), 1 << 22);
            assert!(vm.unlocked_hosts(h, 2 * h).is_empty());
        }
        VmState::remove_interval(&mut vm.locked, h, 2 * h);
        assert_eq!(vm.unlocked_hosts(0, 5 * h), [(0, 4 * h)]);
    }

    #[test]
    fn virtual_queries_stage_unaligned_watched_results_and_keep_reserved_fields_intact() {
        unsafe {
            let flags = MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH;
            let p = virtual_alloc(0, HOST_PAGE * 2, flags, PAGE_READWRITE).unwrap();
            let bytes = p as *mut u8;
            assert!(write_guest_io_bytes(bytes, &[0xac; 192]).is_ok());
            assert_eq!(nt_reset_write_watch(bytes.cast(), HOST_PAGE), 0);
            let mut old = 0;
            let guarded = PAGE_READONLY | PAGE_GUARD;
            assert_eq!(VirtualProtect(bytes.add(PAGE).cast(), PAGE, guarded, &mut old), TRUE);
            assert_eq!(VirtualQuery(bytes.cast(), bytes.add(1).cast(), 48), 48);
            assert!(vm_lock().write_watch_dirty.contains(&p));
            let region = bytes.add(57).cast();
            let returned = bytes.add(113).cast();
            assert_eq!(query_virtual_memory_details(bytes.cast(), 3, region, 48, returned), 0);
            assert_eq!(query_virtual_memory_details(bytes.cast(), 6, bytes.add(129).cast(), 24, NULL.cast()), 0);
            let mut result = [0; 192];
            assert!(read_guest_io_bytes(bytes, &mut result).is_ok());
            let word = |i| usize::from_ne_bytes(result[i..i + 8].try_into().unwrap());
            assert_eq!((word(1), word(9), word(25)), (p, p, PAGE));
            assert_eq!((word(57), word(73), word(81), word(113)), (p, HOST_PAGE * 2, HOST_PAGE * 2, 48));
            assert_eq!(&result[89..113], &[0xac; 24]);
            assert_eq!(&result[129..153], &[0; 24]);
            assert_eq!((result[0], result[49], result[128], result[153]), (0xac, 0xac, 0xac, 0xac));
            assert_eq!(query(p + PAGE).unwrap().protect, guarded);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn partial_release_preserves_surviving_allocations_and_marks_host_padding_free() {
        unsafe {
            let h = HOST_PAGE;
            let p = virtual_alloc(0, 4 * h, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            std::ptr::write_bytes(p as *mut u8, 0x67, 4 * h);
            assert_eq!(free_range(p + 1, 0, MEM_RELEASE), Some((p, 4 * h)));
            assert_eq!(free_range(p + PAGE, 0, MEM_DECOMMIT), None);
            assert_eq!(free_range(p + PAGE - 1, 2, MEM_DECOMMIT), Some((p, 2 * PAGE)));
            assert_eq!(free_range(p, usize::MAX, MEM_RELEASE), None);
            assert_eq!(virtual_free_detailed(p, h, MEM_RELEASE | 0x100), Err(NtVmError::InvalidParameter));
            if h > PAGE {
                // A right-hand allocation cannot begin inside a live host
                // page. The failed trim leaves both protection and data.
                assert_eq!(virtual_free_detailed(p, PAGE, MEM_RELEASE), Err(NtVmError::ConflictingAddresses));
                assert_eq!(query(p).unwrap().region_size, 4 * h);
                assert_eq!((p as *const u8).read(), 0x67);
                let mut old = 0;
                assert_eq!(VirtualProtect((p + PAGE) as LPVOID, PAGE, PAGE_NOACCESS, &mut old), TRUE);
            }
            // Keep one 4 KiB left page, release through the next host
            // boundary, then trim one complete host page from the right.
            assert_eq!(virtual_free_detailed(p + PAGE, 2 * h - PAGE, MEM_RELEASE), Ok((p + PAGE, 2 * h - PAGE)));
            assert_eq!(query(p).unwrap().region_size, PAGE);
            assert_eq!(query(p + 2 * h).unwrap().allocation_base, p + 2 * h);
            assert_eq!((p as *const u8).read(), 0x67);
            assert_eq!(((p + 2 * h) as *const u8).read(), 0x67);
            if h > PAGE {
                assert_eq!(query(p + PAGE).unwrap().state, MEM_FREE);
                assert_eq!(inaccessible(p + PAGE, 1, false), Some(p + PAGE));
                assert_eq!(inaccessible(p + PAGE - 1, 2, true), Some(p + PAGE));
                let mut old = 0;
                assert_eq!(VirtualProtect((p + PAGE) as LPVOID, PAGE, PAGE_READWRITE, &mut old), FALSE);
            }
            virtual_free(p + 3 * h, h, MEM_RELEASE).unwrap();
            assert_eq!(query(p + 2 * h).unwrap().region_size, h);
            virtual_free(p + 2 * h, 0, MEM_RELEASE).unwrap();
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn decommit_two_partial_edges_zeros_only_owned_bytes_while_guards_stay_armed() {
        if HOST_PAGE == PAGE {
            return;
        }
        unsafe {
            let p = virtual_alloc(0, 2 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            std::ptr::write_bytes(p as *mut u8, 0x73, 2 * HOST_PAGE);
            let guarded = PAGE_READWRITE | PAGE_GUARD;
            let guards = [p + PAGE, p + 2 * HOST_PAGE - PAGE];
            let mut old = 0;
            for addr in guards {
                assert_eq!(VirtualProtect(addr as LPVOID, PAGE, guarded, &mut old), TRUE);
            }
            let lo = p + 2 * PAGE;
            let hi = p + 2 * HOST_PAGE - 2 * PAGE;
            virtual_free(lo, hi - lo, MEM_DECOMMIT).unwrap();
            assert_eq!(query(lo).unwrap().state, MEM_RESERVE);
            assert_eq!(query(hi - 1).unwrap().state, MEM_RESERVE);
            assert_eq!(virtual_alloc(lo, hi - lo, MEM_COMMIT, PAGE_READWRITE), Ok(lo));
            let mut snapshot = vec![0x5a; hi - lo];
            assert!(read_guest_io_bytes(lo as *const u8, &mut snapshot).is_ok());
            assert!(snapshot.iter().all(|&b| b == 0));
            for addr in guards {
                assert_eq!(query(addr).unwrap().protect, guarded);
                assert_eq!(accessible_host_end(addr, false), None);
            }
            for addr in [p, hi] {
                let mut byte = [0];
                assert!(read_guest_io_bytes(addr as *const u8, &mut byte).is_ok());
                assert_eq!(byte, [0x73]);
            }
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn decommit_unaligned_releases_inner_host_pages_and_preserves_neighbors() {
        unsafe {
            let p = virtual_alloc(0, 0x20000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
            // Fill 128 KiB with non-zero bytes
            std::ptr::write_bytes(p as *mut u8, 0x5A, 0x20000);
            // Decommit an unaligned 64 KiB slice [p + 4 KiB, p + 68 KiB), spanning 3 complete
            // 16 KiB inner host pages plus partial 4 KiB head/tail sub-pages.
            virtual_free(p + 0x1000, 0x10000, MEM_DECOMMIT).unwrap();
            // Neighboring live bytes before and after must remain untouched.
            assert_eq!(*(p as *const u8), 0x5A);
            assert_eq!(*((p + 0x0FFF) as *const u8), 0x5A);
            assert_eq!(*((p + 0x11000) as *const u8), 0x5A);
            assert_eq!(*((p + 0x1FFFF) as *const u8), 0x5A);
            // Recommit the decommitted range and verify every byte reads zero.
            virtual_alloc(p + 0x1000, 0x10000, MEM_COMMIT, PAGE_READWRITE).unwrap();
            let slice = std::slice::from_raw_parts((p + 0x1000) as *const u8, 0x10000);
            assert!(slice.iter().all(|&b| b == 0));
            // Neighbors still intact after recommit.
            assert_eq!(*(p as *const u8), 0x5A);
            assert_eq!(*((p + 0x11000) as *const u8), 0x5A);
            virtual_free(p, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn heap_summary_tracks_live_bytes_preserves_padding_and_rejects_unindexed_heaps() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());
            let mut buf = [0xceu8; 42];
            let summary = buf.as_mut_ptr().add(1);
            let counts = summary.add(8).cast::<[usize; 4]>();
            assert_eq!(HeapSummary(h, 0, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            summary.cast::<u32>().write_unaligned(39);
            assert_eq!(HeapSummary(h, 0, summary.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            summary.cast::<u32>().write_unaligned(40);
            assert_eq!(HeapSummary(h, 1, summary.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(HeapSummary(GetProcessHeap(), 0, summary.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(&buf[5..], &[0xce; 37]);
            assert_eq!(HeapSummary(h, 0, summary.cast()), TRUE);
            assert_eq!(counts.read_unaligned(), [0; 4]);
            let first = HeapAlloc(h, 0, 257);
            let second = HeapAlloc(h, 0, 514);
            assert!(!first.is_null() && !second.is_null());
            assert_eq!(HeapSummary(h, 0, summary.cast()), TRUE);
            let [allocated, committed, reserved, maximum] = counts.read_unaligned();
            assert_eq!(allocated, 771);
            assert!(committed >= allocated);
            assert_eq!((reserved, maximum), (committed, committed));
            assert_eq!(HeapFree(h, 0, first), TRUE);
            let second = HeapReAlloc(h, 0, second, 768);
            assert!(!second.is_null());
            assert_eq!(HeapSummary(h, 0, summary.cast()), TRUE);
            assert_eq!(counts.read_unaligned()[0], 768);
            assert_eq!(summary.cast::<u32>().read_unaligned(), 40);
            assert_eq!(&buf[5..9], &[0xce; 4]);
            assert_eq!((buf[0], buf[41]), (0xce, 0xce));
            assert_eq!(HeapDestroy(h), TRUE);
            let before = buf;
            assert_eq!(HeapSummary(h, 0, summary.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(buf, before);
        }
    }

    #[test]
    fn rejected_private_heap_writes_preserve_interior_output_watches() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            let block = HeapAlloc(heap, 0, HOST_PAGE + 64);
            assert!(!block.is_null());
            let byte = block.cast::<u8>().add(11);
            let watch = heap::OutputSpan::capture(byte as usize, 1, |_, _| true).unwrap();
            let base = query(block as usize).unwrap().allocation_base as *mut c_void;
            let mut old = 0;
            assert_eq!(VirtualProtect(base, HOST_PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(HeapFree(heap, 0, block), FALSE);
            assert!(HeapReAlloc(heap, 0, block, 32).is_null());
            assert!(HeapReAlloc(heap, 0, block, 4 * HOST_PAGE).is_null());
            assert_eq!(VirtualProtect(base, HOST_PAGE, PAGE_READWRITE, &mut old), TRUE);
            assert!(watch.publish(None, || byte.write(37)));
            let moved = HeapReAlloc(heap, 0, block, 4 * HOST_PAGE);
            assert!(!moved.is_null());
            assert_eq!(moved.cast::<u8>().add(11).read(), 37);
            assert!(!watch.publish(None, || panic!("retired output")));
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn process_code_heap_owns_complete_host_rw_mappings() {
        unsafe {
            let heap = heap::process_code_heap();
            assert!(!heap.is_null());
            assert_eq!(HeapDestroy(heap), FALSE);
            let block = HeapAlloc(heap, 0, HOST_PAGE + 64);
            assert!(!block.is_null());
            let addr = block as usize;
            let base = query(addr).unwrap().allocation_base;
            let old_generation = callback_generation(addr).unwrap();
            let mut old = 0;
            assert_eq!(VirtualProtect(block, PAGE, PAGE_EXECUTE_READ, &mut old), FALSE);
            assert_eq!(VirtualFree(base as *mut _, 0, MEM_RELEASE), FALSE);
            assert!(virtual_free(base + HOST_PAGE, HOST_PAGE, MEM_RELEASE).is_err());
            assert!(virtual_free(base, PAGE, MEM_DECOMMIT).is_err());
            assert!(VirtualAlloc(block, PAGE, MEM_COMMIT, PAGE_NOACCESS).is_null());
            assert!(VirtualAlloc(block, PAGE, MEM_RESET, PAGE_READWRITE).is_null());
            for page in [base, base + HOST_PAGE] {
                assert!(is_guest_exec_vm_addr(page));
                assert_eq!(host_query(page).unwrap().protect, PAGE_READWRITE);
                assert_eq!(query(page).unwrap().protect, PAGE_EXECUTE_READWRITE);
            }
            let watch = heap::OutputSpan::capture(addr + 1, 3, |_, _| true).unwrap();
            assert!(watch.publish(None, || block.cast::<u8>().add(1).write_bytes(42, 3)));
            assert!(HeapReAlloc(heap, 0, block, 256 << 20).is_null());
            assert_eq!(HeapSize(heap, 0, block), HOST_PAGE + 64);
            assert_eq!(callback_generation(addr), Some(old_generation));
            assert!(watch.publish(None, || assert_eq!(block.cast::<u8>().add(1).read(), 42)));
            assert_eq!(HeapFree(heap, 0, block), TRUE);
            assert!(!is_guest_exec_vm_addr(addr));
            let other = HeapAlloc(heap, 0, HOST_PAGE + 64);
            assert!(!other.is_null());
            assert_ne!(callback_generation(other as usize), Some(old_generation));
            assert!(!watch.publish(None, || panic!("stale block")));
            assert_eq!(HeapFree(heap, 0, other), TRUE);
        }
    }

    #[test]
    fn process_heap_array_checks_the_full_output_before_writing() {
        unsafe {
            let before = GetProcessHeaps(0, std::ptr::null_mut());
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            let count = GetProcessHeaps(0, std::ptr::null_mut());
            assert_eq!(count, before + 1);
            let mut raw = vec![0xceu8; 2 + count as usize * std::mem::size_of::<HANDLE>()];
            let out = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(GetProcessHeaps(count - 1, out), count);
            assert!(raw.iter().all(|&byte| byte == 0xce));
            assert_eq!(GetProcessHeaps(count, (usize::MAX - 2) as *mut HANDLE), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            crate::teb::set_last_error(0x7654);
            assert_eq!(GetProcessHeaps(u32::MAX, out), count);
            assert_eq!(crate::teb::last_error(), 0x7654);
            assert_eq!(out.read_unaligned(), GetProcessHeap());
            assert!((1..count as usize).any(|i| out.add(i).read_unaligned() == heap));
            assert_eq!((raw[0], *raw.last().unwrap()), (0xce, 0xce));
            assert_eq!(HeapDestroy(heap), TRUE);
            assert_eq!(GetProcessHeaps(0, std::ptr::null_mut()), before);
        }
    }

    #[test]
    fn custom_heap_walk_and_destroy_track_and_free_blocks() {
        unsafe {
            let h = HeapCreate(0, 0, 0);
            assert!(!h.is_null());
            let p1 = HeapAlloc(h, heap::HEAP_ZERO_MEMORY, 64);
            let p2 = HeapAlloc(h, heap::HEAP_ZERO_MEMORY, 128);
            assert!(!p1.is_null() && !p2.is_null());

            // Walk live entries on custom heap
            let mut entry = [0u8; 40];
            let mut seen = Vec::new();
            while HeapWalk(h, entry.as_mut_ptr() as *mut c_void) == TRUE {
                let ptr = (entry.as_ptr() as *const *mut c_void).read_unaligned();
                let sz = (entry.as_ptr().add(8) as *const u32).read_unaligned();
                let flags = (entry.as_ptr().add(14) as *const u16).read_unaligned();
                assert_eq!(flags, 0x0004);
                seen.push((ptr, sz));
            }
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
            assert_eq!(seen.len(), 2);
            assert!(seen.contains(&(p1, 64)));
            assert!(seen.contains(&(p2, 128)));

            // Destroying the heap frees outstanding blocks cleanly and rejects double-destroy.
            assert_eq!(HeapDestroy(h), TRUE);
            assert_eq!(HeapDestroy(h), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn mem_large_pages_matches_windows_without_privilege() {
        unsafe {
            // Invalid flag combination / misalignment -> ERROR_INVALID_PARAMETER.
            assert!(VirtualAlloc(std::ptr::null_mut(), 0x1000, MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(std::ptr::null_mut(), LARGE_PAGE_SIZE, MEM_RESERVE | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid 2 MiB MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES without SeLockMemoryPrivilege -> ERROR_PRIVILEGE_NOT_HELD.
            assert!(VirtualAlloc(std::ptr::null_mut(), LARGE_PAGE_SIZE, MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
        }
    }

    #[test]
    fn page_guard_validation_and_oneshot_consumption() {
        unsafe {
            // PAGE_GUARD | PAGE_NOACCESS is invalid per Windows docs.
            let p = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(p, 0x1000, PAGE_NOACCESS | PAGE_GUARD, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Setting PAGE_GUARD on a single 4 KiB subpage inside a 16 KiB host page clears
            // cleanly when no sibling subpage is guarded/noaccess.
            assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            assert_eq!(old, PAGE_READWRITE);
            let q = query(p as usize).unwrap();
            assert_eq!(q.protect, PAGE_READWRITE | PAGE_GUARD);

            let res = consume_guard_page(p as usize).expect("first consume");
            assert_eq!(res.old_prot, PAGE_READWRITE | PAGE_GUARD);
            assert!(!res.host_kept_none);
            assert_eq!(consume_guard_page(p as usize), None);
            let q2 = query(p as usize).unwrap();
            assert_eq!(q2.protect, PAGE_READWRITE);
            *(p as *mut u32) = 0x1234_5678;
            assert_eq!(*(p as *const u32), 0x1234_5678);

            // Guarding a full 16 KiB range and consuming only the first 4 KiB subpage preserves
            // sibling PAGE_GUARD protections (keeping the host page PROT_NONE until all siblings clear).
            assert_eq!(VirtualProtect(p, HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            let first = consume_guard_page(p as usize).expect("consume subpage 0");
            assert_eq!(first.old_prot, PAGE_READWRITE | PAGE_GUARD);
            if HOST_PAGE > PAGE {
                assert!(first.host_kept_none, "host page must stay PROT_NONE while sibling subpages remain guarded");
                assert_eq!(query((p as usize) + PAGE).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
                for sub in 1..(HOST_PAGE / PAGE) {
                    let r = consume_guard_page((p as usize) + sub * PAGE).expect("consume sibling");
                    assert_eq!(r.host_kept_none, sub + 1 < HOST_PAGE / PAGE);
                }
            }
            // Once all siblings are consumed, native access is restored.
            *(p as *mut u32) = 0x5566_7788;
            assert_eq!(*(p as *const u32), 0x5566_7788);

            // Guarding page 0 next to a PAGE_NOACCESS sibling keeps the host page PROT_NONE
            // so the PAGE_NOACCESS sibling is never exposed.
            if HOST_PAGE > PAGE {
                assert_eq!(VirtualProtect((p as usize + PAGE) as *mut c_void, PAGE, PAGE_NOACCESS, &mut old), TRUE);
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
                let r = consume_guard_page(p as usize).expect("consume next to PAGE_NOACCESS");
                assert!(r.host_kept_none, "PAGE_NOACCESS sibling must remain protected");
                assert_eq!(VirtualProtect((p as usize + PAGE) as *mut c_void, PAGE, PAGE_READWRITE, &mut old), TRUE);

                // Consuming a PAGE_READONLY | PAGE_GUARD subpage next to a PAGE_READWRITE sibling
                // must restore subpage 0 to PAGE_READONLY logically and keep host PROT_WRITE
                // disabled (PROT_READ only) so writes to subpage 0 still trap while reads work
                // natively and valid writes to subpage 1 are emulated by the fault handler.
                #[cfg(target_vendor = "apple")]
                unsafe fn host_vm_prot(addr: usize) -> i32 {
                    extern "C" {
                        fn mach_task_self() -> u32;
                        fn mach_vm_region(
                            target_task: u32,
                            address: *mut u64,
                            size: *mut u64,
                            flavor: i32,
                            info: *mut i32,
                            info_cnt: *mut u32,
                            object_name: *mut u32,
                        ) -> i32;
                    }
                    let mut qaddr = addr as u64;
                    let mut qsize = 0u64;
                    let mut info = [0i32; 9];
                    let mut cnt = 9u32;
                    let mut obj = 0u32;
                    assert_eq!(
                        mach_vm_region(mach_task_self(), &mut qaddr, &mut qsize, 9, info.as_mut_ptr(), &mut cnt, &mut obj),
                        0
                    );
                    info[0]
                }

                *((p as usize + PAGE) as *mut u32) = 0x1122_3344;
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY | PAGE_GUARD, &mut old), TRUE);
                let ro_res = consume_guard_page(p as usize).expect("consume PAGE_READONLY|PAGE_GUARD next to RW sibling");
                assert_eq!(ro_res.old_prot, PAGE_READONLY | PAGE_GUARD);
                assert!(!ro_res.host_kept_none);
                assert_eq!(query(p as usize).unwrap().protect, PAGE_READONLY);
                assert_eq!(query((p as usize) + PAGE).unwrap().protect, PAGE_READWRITE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "mixed PAGE_READONLY + PAGE_READWRITE host page must remain PROT_READ"
                );
                assert_eq!(*((p as usize + PAGE) as *const u32), 0x1122_3344);
                // Restoring subpage 0 back to PAGE_READWRITE restores native host PROT_WRITE.
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE, &mut old), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ | libc::PROT_WRITE
                );
                *((p as usize + PAGE) as *mut u32) = 0xDEAD_BEEF;
                assert_eq!(*((p as usize + PAGE) as *const u32), 0xDEAD_BEEF);

                // VirtualProtect(base, 4096, PAGE_READONLY) on a 16 KiB PAGE_READWRITE region
                // must also disable host PROT_WRITE so writes to subpage 0 still trap.
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READONLY, &mut old), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(p as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "VirtualProtect(PAGE_READONLY) on 4 KiB subpage must strip host PROT_WRITE"
                );
                assert_eq!(VirtualProtect(p, PAGE, PAGE_READWRITE, &mut old), TRUE);

                // In a clean MEM_WRITE_WATCH allocation with a PAGE_READONLY sibling,
                // try_handle_write_watch_fault must NOT unprotect host PROT_WRITE (so the fault
                // handler emulates the sibling write and calls mark_write_watch_dirty instead).
                let ww = VirtualAlloc(
                    std::ptr::null_mut(),
                    HOST_PAGE,
                    MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                    PAGE_READWRITE,
                );
                assert!(!ww.is_null());
                assert_eq!(VirtualProtect(ww, PAGE, PAGE_READONLY | PAGE_GUARD, &mut old), TRUE);
                let ww_res = consume_guard_page(ww as usize).expect("consume RO guard in clean write-watch");
                assert!(!ww_res.host_kept_none);
                assert_eq!(query(ww as usize).unwrap().protect, PAGE_READONLY);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    host_vm_prot(ww as usize) & (libc::PROT_READ | libc::PROT_WRITE),
                    libc::PROT_READ,
                    "mixed RO + RW write-watch host page must keep PROT_WRITE stripped"
                );
                assert!(
                    !try_handle_write_watch_fault((ww as usize) + PAGE + 4, true),
                    "write-watch fast path must not grant host PROT_WRITE while a sibling is PAGE_READONLY"
                );
                assert_eq!(VirtualFree(ww, 0, MEM_RELEASE), TRUE);
            }

            // VirtualAlloc with MEM_COMMIT | PAGE_GUARD directly (single 4 KiB page).
            let p2 = VirtualAlloc(std::ptr::null_mut(), PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD);
            assert!(!p2.is_null());
            assert_eq!(query(p2 as usize).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            let r2 = consume_guard_page(p2 as usize).expect("consume p2");
            assert!(!r2.host_kept_none);
            *(p2 as *mut u32) = 0xCAFE_BABE;
            assert_eq!(*(p2 as *const u32), 0xCAFE_BABE);

            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(p2, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn private_allocations_reject_copy_on_write_without_changing_existing_protections() {
        unsafe {
            let flags = MEM_RESERVE | MEM_COMMIT;
            let private = VirtualAlloc(NULL, HOST_PAGE, flags, PAGE_READWRITE);
            assert!(!private.is_null());
            let mut previous = 0xabcd;
            for prot in [PAGE_WRITECOPY, PAGE_EXECUTE_WRITECOPY, PAGE_WRITECOPY | PAGE_GUARD] {
                assert!(VirtualAlloc(NULL, HOST_PAGE, flags, prot).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert!(VirtualAlloc(private, HOST_PAGE, MEM_COMMIT, prot).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(VirtualProtect(private, HOST_PAGE, prot, &mut previous), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(previous, 0xabcd);
                assert_eq!(query(private as usize).unwrap().protect, PAGE_READWRITE);
            }
            assert_eq!(VirtualFree(private, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn protection_outputs_reject_inaccessible_storage_and_stage_a_writable_sibling() {
        unsafe {
            let base = VirtualAlloc(NULL, 2 * HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!base.is_null());
            let p = base.cast::<u8>();
            let out = p.add(PAGE + 1).cast::<u32>();
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READONLY, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READONLY, p.add(PAGE - 1).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READONLY, usize::MAX as *mut u32), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(query(base as usize).unwrap().protect, PAGE_READWRITE);
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READONLY, out), TRUE);
            assert_eq!(out.read_unaligned(), PAGE_READWRITE);
            let guarded = PAGE_READWRITE | PAGE_GUARD;
            assert_eq!(VirtualProtect(base, PAGE, guarded, out), TRUE);
            let mut bytes = [0u8; 4];
            assert!(read_guest_io_bytes(out.cast(), &mut bytes).is_ok());
            assert_eq!(u32::from_ne_bytes(bytes), PAGE_READONLY);
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READWRITE, p.add(1).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(query(base as usize).unwrap().protect, guarded);
            let mut old = 0;
            assert_eq!(VirtualProtect(base, PAGE, PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(old, guarded);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn write_watch_checked_native_outputs_preserve_unreported_dirty_pages() {
        use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER};
        unsafe {
            let len = 3 * HOST_PAGE;
            let base = VirtualAlloc(NULL, len, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE);
            assert!(!base.is_null());
            assert_eq!(
                registered_view_pair(base as usize, base as usize + len - 1),
                [Some((base as usize, MEM_PRIVATE)); 2],
            );
            let mut raw = [0xceu8; 30];
            let out = raw.as_mut_ptr().add(1).cast::<LPVOID>();
            let count = raw.as_mut_ptr().add(17).cast::<usize>();
            let granularity = raw.as_mut_ptr().add(25).cast::<u32>();
            count.write_unaligned(0);
            assert_eq!(GetWriteWatch(0, base, len, out, count, granularity), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(nt_get_write_watch(0, base, len, std::ptr::null_mut(), count, granularity), STATUS_INVALID_PARAMETER);
            assert_eq!(nt_get_write_watch(0, base, len, out, count, std::ptr::null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(nt_reset_write_watch(base, usize::MAX), STATUS_INVALID_PARAMETER);
            count.write_unaligned(2);
            assert_eq!(GetWriteWatch(0, base, len, out, std::ptr::null_mut(), granularity), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert!(try_handle_write_watch_fault(base as usize + 3, true));
            assert!(try_handle_write_watch_fault(base as usize + 2 * HOST_PAGE + 7, true));
            let bad = (usize::MAX - 3) as *mut LPVOID;
            assert_eq!(nt_get_write_watch(1, base, len, bad, count, granularity), STATUS_ACCESS_VIOLATION);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(granularity.read_unaligned(), 0xcece_cece);

            count.write_unaligned(1);
            crate::teb::set_last_error(0x4321);
            assert_eq!(nt_get_write_watch(1, base, len, out, count, granularity), 0);
            assert_eq!(crate::teb::last_error(), 0x4321);
            assert_eq!(out.read_unaligned(), base);
            assert_eq!(out.add(1).cast::<usize>().read_unaligned(), usize::from_ne_bytes([0xce; 8]));
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(granularity.read_unaligned(), HOST_PAGE as u32);
            assert_eq!(nt_get_write_watch(0, base, len, out, count, granularity), 0);
            assert_eq!(out.read_unaligned() as usize, base as usize + 2 * HOST_PAGE);
            assert_eq!(nt_reset_write_watch(base, len), 0);

            // A scalar written to a clean watched page must itself count
            // as a write. Do not issue a direct store through a trapped page.
            let watched = base.cast::<u8>().add(HOST_PAGE + 1).cast::<u32>();
            assert_eq!(GetWriteWatch(0, base, len, out, count, watched), 0);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(watched.read_unaligned(), HOST_PAGE as u32);
            count.write_unaligned(2);
            assert_eq!(nt_get_write_watch(1, base, len, out, count, granularity), 0);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(out.read_unaligned() as usize, base as usize + HOST_PAGE);
            assert_eq!((raw[0], raw[29]), (0xce, 0xce));
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn write_watch_tracks_resets_and_validates() {
        unsafe {
            // MEM_WRITE_WATCH without MEM_RESERVE fails with ERROR_INVALID_PARAMETER.
            assert!(VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let region_sz = HOST_PAGE * 4;
            let base = VirtualAlloc(std::ptr::null_mut(), region_sz, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE);
            assert!(!base.is_null());

            // Initially 0 dirty pages.
            let mut addrs = [std::ptr::null_mut(); 8];
            let mut count = addrs.len();
            let mut gran = 0u32;
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);
            assert_eq!(gran, HOST_PAGE as u32);

            // Simulate hardware write faults on host page 1 and host page 3.
            let p1 = (base as usize) + HOST_PAGE;
            let p3 = (base as usize) + HOST_PAGE * 3;
            assert!(try_handle_write_watch_fault(p1 + 16, true));
            *(p1 as *mut u32) = 0xAAAA_BBBB;
            assert!(try_handle_write_watch_fault(p3 + 64, true));
            *(p3 as *mut u32) = 0xCCCC_DDDD;

            // Non-reset query returns both pages in ascending order.
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 2);
            assert_eq!(addrs[0] as usize, p1);
            assert_eq!(addrs[1] as usize, p3);

            // Partial reset (capacity 1) resets ONLY the first returned page (p1), leaving p3 dirty.
            count = 1;
            assert_eq!(GetWriteWatch(WRITE_WATCH_FLAG_RESET, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, p1);

            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, p3);

            // ResetWriteWatch clears remaining dirty pages.
            assert_eq!(ResetWriteWatch(base, region_sz), 0);
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);

            // On 16 KiB host pages, a PAGE_GUARD or PAGE_NOACCESS sibling subpage prevents
            // try_handle_write_watch_fault from lifting host protection on the whole host page;
            // emulated stores record dirtiness via mark_write_watch_dirty instead.
            if HOST_PAGE > PAGE {
                let mut old = 0u32;
                let p0 = base as usize;
                assert_eq!(VirtualProtect((p0 + PAGE) as *mut c_void, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
                assert!(
                    !try_handle_write_watch_fault(p0 + 16, true),
                    "write-watch fast path must not unprotect a host page with a PAGE_GUARD sibling"
                );
                mark_write_watch_dirty(p0 + 16);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p0);
                // Clear sibling guard and verify normal reset.
                assert_eq!(VirtualProtect((p0 + PAGE) as *mut c_void, PAGE, PAGE_READWRITE, &mut old), TRUE);
                assert_eq!(ResetWriteWatch(base, region_sz), 0);
            }

            // On 16 KiB host pages, decommitting a single 4 KiB subpage must preserve
            // write-watch trapping on clean surviving siblings and preserve dirty state on
            // already-written surviving siblings until all subpages are decommitted or reset.
            if HOST_PAGE > PAGE {
                #[cfg(target_vendor = "apple")]
                unsafe fn query_host_vm_prot(addr: usize) -> i32 {
                    const VM_REGION_BASIC_INFO_64: i32 = 9;
                    const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
                    extern "C" {
                        fn mach_task_self() -> u32;
                        fn mach_vm_region(
                            target_task: u32,
                            address: *mut u64,
                            size: *mut u64,
                            flavor: i32,
                            info: *mut i32,
                            info_cnt: *mut u32,
                            object_name: *mut u32,
                        ) -> i32;
                    }
                    let mut query_addr = addr as u64;
                    let mut query_size = 0u64;
                    let mut info = [0i32; 9];
                    let mut count = VM_REGION_BASIC_INFO_COUNT_64;
                    let mut obj = 0u32;
                    let kr = mach_vm_region(
                        mach_task_self(),
                        &mut query_addr,
                        &mut query_size,
                        VM_REGION_BASIC_INFO_64,
                        info.as_mut_ptr(),
                        &mut count,
                        &mut obj,
                    );
                    assert_eq!(kr, 0, "mach_vm_region failed: {kr}");
                    assert!(query_addr <= addr as u64 && (addr as u64) < query_addr + query_size);
                    info[0]
                }

                // 1. Clean host page: decommit subpage 0 -> host page must rearm read-only (no VM_PROT_WRITE).
                let p2 = (base as usize) + HOST_PAGE * 2;
                assert_eq!(VirtualFree(p2 as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    query_host_vm_prot(p2) & libc::PROT_WRITE,
                    0,
                    "clean write-watch host page must keep PROT_WRITE stripped after sibling subpage decommit"
                );
                // Subsequent write fault on surviving sibling subpage 1 is still tracked.
                assert!(try_handle_write_watch_fault(p2 + PAGE + 8, true));
                *((p2 + PAGE) as *mut u32) = 0x1357_2468;
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p2);

                // 2. Dirty host page: decommit sibling subpage 2 -> dirty record for surviving subpage 1 stays intact.
                assert_eq!(VirtualFree((p2 + PAGE * 2) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, p2);

                // ResetWriteWatch clears dirty state and rearms write trapping on the remaining committed subpages.
                assert_eq!(ResetWriteWatch(base, region_sz), 0);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(p2) & libc::PROT_WRITE, 0);

                // 3. Decommit remaining committed subpages -> host page drops to PROT_NONE and tracking clears.
                assert!(try_handle_write_watch_fault(p2 + PAGE + 16, true));
                assert_eq!(VirtualFree((p2 + PAGE) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                assert_eq!(VirtualFree((p2 + PAGE * 3) as *mut c_void, PAGE, MEM_DECOMMIT), TRUE);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, base, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 0);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(p2), 0);
            }

            // Non-write-watch region rejected with u32::MAX / ERROR_INVALID_PARAMETER.
            let plain = VirtualAlloc(std::ptr::null_mut(), HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!plain.is_null());
            assert_eq!(GetWriteWatch(0, plain, HOST_PAGE, addrs.as_mut_ptr(), &mut count, &mut gran), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(ResetWriteWatch(plain, HOST_PAGE), u32::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(plain, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn reset_loss_intervals_coalesce_split_and_match_individual_guest_pages() {
        let mut vm = VmState::default();
        let wide = 1usize << 40;
        vm.record_reset(PAGE, wide);
        vm.record_reset(wide, 2 * wide);
        assert_eq!(vm.reset_discardable.len(), 1);
        vm.clear_reset(wide, wide + PAGE);
        assert_eq!(vm.reset_discardable.get(&PAGE), Some(&wide));
        assert_eq!(vm.reset_discardable.get(&(wide + PAGE)), Some(&(2 * wide)));
        vm.clear_reset(0, 2 * wide);
        assert!(vm.reset_discardable.is_empty());

        let mut model = [false; 64];
        let mut seed = 0x51a3_8b1du32;
        for _ in 0..512 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let lo = ((seed >> 16) % 64) as usize;
            let hi = lo + (seed as usize % (65 - lo));
            let marked = seed & 0x200 != 0;
            if marked {
                vm.record_reset(lo * PAGE, hi * PAGE);
            } else {
                vm.clear_reset(lo * PAGE, hi * PAGE);
            }
            model[lo..hi].fill(marked);
            let mut actual = [false; 64];
            let mut previous = None;
            for (&start, &end) in &vm.reset_discardable {
                assert!(start < end && previous.is_none_or(|last| last < start));
                actual[start / PAGE..end / PAGE].fill(true);
                previous = Some(end);
            }
            assert_eq!(actual, model);
        }
    }

    #[test]
    fn discard_uses_owned_tail_padding_and_keeps_loss_records_inside_the_allocation() {
        unsafe {
            for len in [PAGE, HOST_PAGE + PAGE] {
                let base = virtual_alloc(0, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
                let tail = base + len - PAGE;
                (base as *mut u8).write_volatile(0x6b);
                assert_eq!(DiscardVirtualMemory(tail as LPVOID, PAGE), err::ERROR_SUCCESS);
                if tail != base {
                    assert_eq!((base as *const u8).read_volatile(), 0x6b);
                }
                {
                    let vm = vm_lock();
                    assert_eq!(vm.reset_discardable.get(&tail), Some(&(base + len)));
                }
                assert_eq!(query(tail).unwrap().state, MEM_COMMIT);
                virtual_free(base, 0, MEM_RELEASE).unwrap();
                assert!(!vm_lock().reset_discardable.contains_key(&tail));
            }
            if HOST_PAGE > PAGE {
                let base = virtual_alloc(0, 2 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).unwrap();
                (base as *mut u8).write_volatile(0x45);
                assert_eq!(
                    DiscardVirtualMemory((base + PAGE) as LPVOID, PAGE),
                    err::ERROR_NOT_SUPPORTED,
                );
                assert_eq!((base as *const u8).read_volatile(), 0x45);
                virtual_free(base, 0, MEM_RELEASE).unwrap();
            }
        }
    }

    #[test]
    fn discard_validates_the_whole_range_and_preserves_committed_protection() {
        unsafe {
            let len = 3 * HOST_PAGE;
            let base = VirtualAlloc(NULL, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!base.is_null());
            let p = base.cast::<u8>();
            p.write_volatile(0x57);
            p.add(2 * HOST_PAGE).write_volatile(0x8a);
            let middle = p.add(HOST_PAGE).cast::<c_void>();
            let mut old = 0;
            assert_eq!(VirtualProtect(middle, HOST_PAGE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(DiscardVirtualMemory(base, len), err::ERROR_INVALID_PARAMETER);
            assert_eq!(p.read_volatile(), 0x57);
            assert_eq!(DiscardVirtualMemory(middle, len), err::ERROR_INVALID_ADDRESS);
            assert_eq!(DiscardVirtualMemory(p.add(1).cast(), PAGE), err::ERROR_INVALID_PARAMETER);
            assert_eq!(DiscardVirtualMemory(base, PAGE - 1), err::ERROR_INVALID_PARAMETER);
            assert_eq!(DiscardVirtualMemory(NULL, PAGE), err::ERROR_INVALID_ADDRESS);
            if HOST_PAGE > PAGE {
                assert_eq!(DiscardVirtualMemory(base, PAGE), err::ERROR_NOT_SUPPORTED);
            }
            assert!(VirtualAlloc(base, len, MEM_RESET | MEM_COMMIT, PAGE_NOACCESS).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(VirtualAlloc(base, len, MEM_RESET | MEM_RESET_UNDO, PAGE_NOACCESS).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualProtect(middle, HOST_PAGE, PAGE_READWRITE, &mut old), TRUE);
            crate::teb::set_last_error(0xa55a);
            assert_eq!(DiscardVirtualMemory(middle, HOST_PAGE), err::ERROR_SUCCESS);
            assert_eq!(crate::teb::last_error(), 0xa55a);
            assert_eq!(p.read_volatile(), 0x57);
            assert_eq!(p.add(2 * HOST_PAGE).read_volatile(), 0x8a);
            let info = query(middle as usize).unwrap();
            assert_eq!(info.state, MEM_COMMIT);
            assert_eq!(info.protect, PAGE_READWRITE);
            assert!(VirtualAlloc(middle, HOST_PAGE, MEM_RESET_UNDO, PAGE_NOACCESS).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(VirtualFree(base, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn memory_reset_requires_confirmed_pagefile_origin_for_shared_views() {
        use crate::kernel32::file::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile};
        use crate::kernel32::threads::CloseHandle;
        unsafe {
            let file = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, HOST_PAGE as u32, std::ptr::null());
            assert!(!file.is_null());
            let view = MapViewOfFile(file, 2, 0, 0, 0);
            assert!(!view.is_null());
            assert_eq!(VirtualAlloc(view, HOST_PAGE, MEM_RESET, PAGE_READONLY), view);
            assert_eq!(UnmapViewOfFile(view), TRUE);
            assert_eq!(CloseHandle(file), TRUE);
            assert!(!vm_lock().reset_discardable.range(..=view as usize).next_back()
                .is_some_and(|(_, &end)| end > view as usize));

            // Registration without confirmed anonymous origin must not
            // become discardable just because no path has been recorded.
            let external = libc::mmap(
                NULL, HOST_PAGE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0,
            );
            assert_ne!(external, libc::MAP_FAILED);
            register_mapped_view(external as usize, HOST_PAGE, PAGE_READWRITE);
            assert!(VirtualAlloc(external, HOST_PAGE, MEM_RESET, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(DiscardVirtualMemory(external, HOST_PAGE), err::ERROR_INVALID_ADDRESS);
            unregister_mapped_view(external as usize, HOST_PAGE);
            assert_eq!(libc::munmap(external, HOST_PAGE), 0);
        }
    }

    #[test]
    fn mem_reset_and_undo_and_virtual_alloc_ex_and_flush_buffers() {
        unsafe {
            // MEM_RESET on full host pages marks them MADV_FREE_REUSABLE; MEM_RESET_UNDO
            // must fail honestly with ERROR_INVALID_ADDRESS because XNU cannot prove a
            // discardable page was not purged and zero-refaulted. On 16 KiB host pages, a
            // partial MEM_RESET_UNDO on the first 4 KiB must preserve loss tracking for the
            // remaining 12 KiB sibling subpages.
            let sz = HOST_PAGE * 2;
            let p = VirtualAlloc(std::ptr::null_mut(), sz, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());
            *(p as *mut u64) = 0x1122_3344_5566_7788;
            assert_eq!(VirtualAlloc(p, sz, MEM_RESET, PAGE_READWRITE), p);
            if HOST_PAGE > PAGE {
                assert!(VirtualAlloc(p, PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
                // Untouched sibling subpages on the same 16 KiB host page still report data loss!
                let sibling = (p as usize + PAGE) as *mut c_void;
                assert!(VirtualAlloc(sibling, HOST_PAGE - PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
                // Second host page also still reports data loss.
                let hp2 = (p as usize + HOST_PAGE) as *mut c_void;
                assert!(VirtualAlloc(hp2, HOST_PAGE, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            } else {
                assert!(VirtualAlloc(p, sz, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            }
            // Once MADV_FREE_REUSE has been restored and cleared, a subsequent MEM_RESET_UNDO
            // on retained memory (or a sub-host-page MEM_RESET that never advised MADV_FREE_REUSABLE)
            // succeeds truthfully.
            *(p as *mut u64) = 0x8877_6655_4433_2211;
            if HOST_PAGE > PAGE {
                assert_eq!(VirtualAlloc(p, PAGE, MEM_RESET, PAGE_READWRITE), p);
            }
            assert_eq!(VirtualAlloc(p, PAGE, MEM_RESET_UNDO, PAGE_READWRITE), p);
            assert_eq!(*(p as *const u64), 0x8877_6655_4433_2211);
            assert!(VirtualAlloc(std::ptr::null_mut(), sz, MEM_RESET_UNDO, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(VirtualFree(p, 0, MEM_RELEASE), TRUE);

            // VirtualAllocEx: CURRENT_PROCESS and OpenProcess(self) succeed; NULL/bogus -> ERROR_INVALID_HANDLE.
            let p_ex = VirtualAllocEx(crate::handles::CURRENT_PROCESS, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p_ex.is_null());
            assert_eq!(VirtualFree(p_ex, 0, MEM_RELEASE), TRUE);

            let self_h = crate::kernel32::process::OpenProcess(0x1FFFFF, FALSE, std::process::id());
            assert!(!self_h.is_null());
            let p_ex2 = VirtualAllocEx(self_h, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p_ex2.is_null());
            assert_eq!(VirtualFree(p_ex2, 0, MEM_RELEASE), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(self_h), TRUE);

            assert!(VirtualAllocEx(std::ptr::null_mut(), std::ptr::null_mut(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // VirtualAlloc2: NULL process handle targets current process per Windows docs.
            let p2 = VirtualAlloc2(std::ptr::null_mut(), std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, std::ptr::null_mut(), 0);
            assert!(!p2.is_null());
            assert_eq!(VirtualFree(p2, 0, MEM_RELEASE), TRUE);
            assert!(VirtualAlloc2(0xDEADusize as HANDLE, std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE, std::ptr::null_mut(), 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // FlushProcessWriteBuffers completes cleanly under multi-threaded load.
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s2 = std::sync::Arc::clone(&stop);
            let worker = std::thread::spawn(move || {
                while !s2.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
            for _ in 0..8 {
                FlushProcessWriteBuffers();
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            worker.join().unwrap();
        }
    }

    #[cfg(target_vendor = "apple")]
    unsafe fn query_host_vm_prot(addr: usize) -> i32 {
        const VM_REGION_BASIC_INFO_64: i32 = 9;
        const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
        extern "C" {
            fn mach_task_self() -> u32;
            fn mach_vm_region(
                target_task: u32,
                address: *mut u64,
                size: *mut u64,
                flavor: i32,
                info: *mut i32,
                info_cnt: *mut u32,
                object_name: *mut u32,
            ) -> i32;
        }
        let mut query_addr = addr as u64;
        let mut query_size = 0u64;
        let mut info = [0i32; 9];
        let mut count = VM_REGION_BASIC_INFO_COUNT_64;
        let mut obj = 0u32;
        let kr = mach_vm_region(
            mach_task_self(),
            &mut query_addr,
            &mut query_size,
            VM_REGION_BASIC_INFO_64,
            info.as_mut_ptr(),
            &mut count,
            &mut obj,
        );
        assert_eq!(kr, 0, "mach_vm_region failed: {kr}");
        info[0]
    }

    #[test]
    fn write_watch_and_mixed_subpage_kernel_io_reads() {
        use crate::kernel32::file::{CreatePipe, PeekNamedPipe, ReadFile, ReadFileEx, WriteFile, OVERLAPPED};
        unsafe {
            // 1. Clean MEM_WRITE_WATCH buffer (2 host pages) passed directly to disk ReadFile,
            //    overlapped ReadFile, ReadFileEx, and ResetWriteWatch + re-read.
            let region_sz = HOST_PAGE * 2;
            let buf = VirtualAlloc(
                std::ptr::null_mut(),
                region_sz,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!buf.is_null());
            let base = buf as usize;
            let mut addrs = [std::ptr::null_mut::<c_void>(); 8];
            let mut count = addrs.len();
            let mut gran = 0u32;
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 0);

            // Create a temporary disk file under virtual W:\ drive.
            let tmp_dir = std::env::temp_dir().join(format!("win32rt_ww_io_{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp_file = tmp_dir.join("payload.bin");
            std::fs::write(&tmp_file, b"hello write-watch disk io!").unwrap();
            crate::path::add_mount("W:", &tmp_dir);
            let hdisk = crate::kernel32::file::create_file(
                "W:\\payload.bin",
                0x8000_0000, // GENERIC_READ
                3,           // OPEN_EXISTING
                0,
            )
            .expect("open test disk file");

            // Sync disk ReadFile into clean MEM_WRITE_WATCH page 0: succeeds and marks ONLY page 0 dirty!
            let mut got = 0u32;
            assert_eq!(ReadFile(hdisk, buf, region_sz as u32, &mut got, std::ptr::null_mut()), TRUE);
            assert_eq!(got, 26);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 26), b"hello write-watch disk io!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);

            // ResetWriteWatch rearms page 0; overlapped ReadFile at offset 6 into page 1 marks ONLY page 1 dirty!
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.offset = 6;
            let page1 = (base + HOST_PAGE) as *mut c_void;
            assert_eq!(ReadFile(hdisk, page1, 11, &mut got, &mut ov), TRUE);
            assert_eq!(got, 11);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 11), b"write-watch");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            // ResetWriteWatch + ReadFileEx into clean page 0 also succeeds and marks page 0 dirty.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let mut ov_ex: OVERLAPPED = std::mem::zeroed();
            assert_eq!(ReadFileEx(hdisk, buf, 5, &mut ov_ex, None), TRUE);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 5), b"hello");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);
            assert_eq!(crate::kernel32::threads::CloseHandle(hdisk), TRUE);
            let _ = std::fs::remove_dir_all(&tmp_dir);

            // 2. Clean MEM_WRITE_WATCH buffer with anonymous pipe: PeekNamedPipe + sync ReadFile + overlapped ReadFile.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            let (mut prd, mut pwr) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(CreatePipe(&mut prd, &mut pwr, std::ptr::null_mut(), 0), TRUE);
            let mut written = 0u32;
            assert_eq!(WriteFile(pwr, b"pipe-sync!".as_ptr() as *const c_void, 10, &mut written, std::ptr::null_mut()), TRUE);
            let mut peeked = 0u32;
            assert_eq!(
                PeekNamedPipe(prd, page1, 10, &mut peeked, std::ptr::null_mut(), std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(peeked, 10);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 10), b"pipe-sync!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            assert_eq!(ReadFile(prd, buf, 10, &mut got, std::ptr::null_mut()), TRUE);
            assert_eq!(got, 10);
            assert_eq!(std::slice::from_raw_parts(buf as *const u8, 10), b"pipe-sync!");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base);

            // Overlapped pipe ReadFile into clean page 1 after ResetWriteWatch.
            assert_eq!(ResetWriteWatch(buf, region_sz), 0);
            assert_eq!(WriteFile(pwr, b"pipe-ov".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
            let mut pov: OVERLAPPED = std::mem::zeroed();
            assert_eq!(ReadFile(prd, page1, 7, &mut got, &mut pov), TRUE);
            assert_eq!(got, 7);
            assert_eq!(std::slice::from_raw_parts(page1 as *const u8, 7), b"pipe-ov");
            count = addrs.len();
            assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
            assert_eq!(count, 1);
            assert_eq!(addrs[0] as usize, base + HOST_PAGE);

            // 3. Mixed 4 KiB PAGE_READONLY + 4 KiB PAGE_READWRITE subpages on one 16 KiB host page:
            //    pipe ReadFile into the writable sibling succeeds while keeping host page PROT_READ,
            //    and ReadFile into the PAGE_READONLY sibling fails cleanly.
            if HOST_PAGE > PAGE {
                let mut old_prot = 0u32;
                assert_eq!(VirtualProtect(buf, PAGE, PAGE_READONLY, &mut old_prot), TRUE);
                assert_eq!(ResetWriteWatch(buf, region_sz), 0);
                let rw_sub = (base + PAGE) as *mut c_void;
                assert_eq!(WriteFile(pwr, b"subpage".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, rw_sub, 7, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(got, 7);
                assert_eq!(std::slice::from_raw_parts(rw_sub as *const u8, 7), b"subpage");
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(base), 1, "host page must stay PROT_READ for RO sibling");
                assert_eq!(WriteFile(pwr, b"rofail!".as_ptr() as *const c_void, 7, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, buf, 7, &mut got, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                // Kernel EFAULT leaves the unread pipe bytes intact; drain them before the next pipe test.
                let mut drain_buf = [0u8; 7];
                assert_eq!(ReadFile(prd, drain_buf.as_mut_ptr() as *mut c_void, 7, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&drain_buf[..got as usize], b"rofail!");

                // 4. Partial host-page ResetWriteWatch / GetWriteWatch(WRITE_WATCH_FLAG_RESET)
                //    must fail honestly with ERROR_NOT_SUPPORTED and preserve sibling dirty records!
                assert_eq!(ResetWriteWatch(buf, PAGE), u32::MAX);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                count = addrs.len();
                assert_eq!(
                    GetWriteWatch(WRITE_WATCH_FLAG_RESET, buf, PAGE, addrs.as_mut_ptr(), &mut count, &mut gran),
                    u32::MAX
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                // Non-resetting GetWriteWatch still reports the dirty host page intact.
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 1);
                assert_eq!(addrs[0] as usize, base);
                // Full host-page reset succeeds cleanly.
                assert_eq!(ResetWriteWatch(buf, HOST_PAGE), 0);
                count = addrs.len();
                assert_eq!(GetWriteWatch(0, buf, region_sz, addrs.as_mut_ptr(), &mut count, &mut gran), 0);
                assert_eq!(count, 0);

                // 5. Ordinary (non-write-watch) RW allocation with first 4 KiB protected PAGE_NOACCESS:
                //    host_mprotect(..., PROT_NONE) sets HAS_IO_RESTRICTED_PAGES even if no prior
                //    write-watch or RO restriction existed, so ReadFile into the writable sibling
                //    succeeds via the isolated alias while the host page stays PROT_NONE.
                let plain = VirtualAlloc(std::ptr::null_mut(), HOST_PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
                assert!(!plain.is_null());
                let plain_base = plain as usize;
                HAS_IO_RESTRICTED_PAGES.store(false, std::sync::atomic::Ordering::Release);
                let prev_ww = HAS_WRITE_WATCH_PAGES.swap(false, std::sync::atomic::Ordering::AcqRel);
                let mut old_p = 0u32;
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_NOACCESS, &mut old_p), TRUE);
                assert!(HAS_IO_RESTRICTED_PAGES.load(std::sync::atomic::Ordering::Acquire));
                let plain_rw_sub = (plain_base + PAGE) as *mut c_void;
                assert!(needs_io_write_staging(plain_rw_sub as usize, 8));
                assert_eq!(WriteFile(pwr, b"noacc-rw".as_ptr() as *const c_void, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, plain_rw_sub, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(got, 8);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(plain_base), 0, "host page must stay PROT_NONE for NOACCESS sibling");
                assert_eq!(WriteFile(pwr, b"failnoac".as_ptr() as *const c_void, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(ReadFile(prd, plain, 8, &mut got, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                let mut drain_noacc = [0u8; 8];
                assert_eq!(ReadFile(prd, drain_noacc.as_mut_ptr() as *mut c_void, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&drain_noacc[..got as usize], b"failnoac");
                // Restore PAGE_READWRITE on subpage 0 to verify the alias write actually landed in subpage 1.
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_READWRITE, &mut old_p), TRUE);
                assert_eq!(std::slice::from_raw_parts(plain_rw_sub as *const u8, 8), b"noacc-rw");

                // 6. WriteFile source on a readable 4 KiB sibling sharing a 16 KiB host page with
                //    a PAGE_GUARD sibling succeeds via the isolated read-only alias without
                //    consuming or exposing PAGE_GUARD, while reading from the guarded subpage fails.
                assert_eq!(VirtualProtect(plain, PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old_p), TRUE);
                assert!(needs_io_read_staging(plain_rw_sub as usize, 8));
                assert_eq!(WriteFile(pwr, plain_rw_sub, 8, &mut written, std::ptr::null_mut()), TRUE);
                assert_eq!(written, 8);
                let mut rx = [0u8; 8];
                assert_eq!(ReadFile(prd, rx.as_mut_ptr() as *mut c_void, 8, &mut got, std::ptr::null_mut()), TRUE);
                assert_eq!(&rx[..got as usize], b"noacc-rw");
                // Guard bit on subpage 0 must still be armed and host page still PROT_NONE.
                assert_eq!(query(plain_base).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
                #[cfg(target_vendor = "apple")]
                assert_eq!(query_host_vm_prot(plain_base), 0, "host page must stay PROT_NONE for PAGE_GUARD sibling");
                // Passing the PAGE_GUARD subpage itself as a WriteFile source fails cleanly with ERROR_NOACCESS.
                assert_eq!(WriteFile(pwr, plain, 8, &mut written, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                assert_eq!(query(plain_base).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);

                HAS_WRITE_WATCH_PAGES.store(prev_ww, std::sync::atomic::Ordering::Release);
                assert_eq!(VirtualFree(plain, 0, MEM_RELEASE), TRUE);
            }

            assert_eq!(crate::kernel32::threads::CloseHandle(prd), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(pwr), TRUE);
            assert_eq!(VirtualFree(buf, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn virtual_ex_validates_process_handle_and_decommit_bounds() {
        unsafe {
            let p = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!p.is_null());

            // VirtualProtectEx / VirtualQueryEx / VirtualFreeEx reject invalid process handles.
            let mut old = 0u32;
            assert_eq!(VirtualProtectEx(std::ptr::null_mut(), p, PAGE, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualProtectEx(0xDEADusize as HANDLE, p, PAGE, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let mut mbi = MemoryBasicInformation::default();
            let mbi_sz = std::mem::size_of::<MemoryBasicInformation>();
            assert_eq!(VirtualQueryEx(std::ptr::null_mut(), p, &mut mbi, mbi_sz), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualQuery(p, std::ptr::null_mut(), mbi_sz), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // VirtualQuery writes safely to unaligned output buffer.
            let mut raw = [0u8; std::mem::size_of::<MemoryBasicInformation>() + 1];
            let unaligned = raw.as_mut_ptr().add(1) as *mut MemoryBasicInformation;
            assert_eq!(VirtualQueryEx(crate::handles::CURRENT_PROCESS, p, unaligned, mbi_sz), mbi_sz);
            let q = std::ptr::read_unaligned(unaligned);
            assert_eq!(q.allocation_base, p as usize);
            assert_eq!(q.state, MEM_COMMIT);

            // A partial output crossing into a protected page must not
            // write a prefix or consume the guard on the second page.
            let guard = p.cast::<u8>().add(HOST_PAGE);
            let partial = guard.sub(mbi_sz - 1);
            partial.write(0x78);
            assert_eq!(VirtualProtect(guard.cast(), HOST_PAGE, PAGE_READWRITE | PAGE_GUARD, &mut old), TRUE);
            assert_eq!(VirtualQuery(p, partial.cast(), mbi_sz), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(partial.read(), 0x78);
            assert_eq!(query(guard as usize).unwrap().protect, PAGE_READWRITE | PAGE_GUARD);
            // A larger supplied capacity alone does not enlarge the write.
            assert_eq!(VirtualQuery(p, guard.sub(mbi_sz).cast(), mbi_sz + 1), mbi_sz);

            // MEM_DECOMMIT exceeding allocation size must fail without corrupting neighbors.
            assert_eq!(VirtualFree(p, 0x20000, MEM_DECOMMIT), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);

            assert_eq!(VirtualFreeEx(std::ptr::null_mut(), p, 0, MEM_RELEASE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(VirtualFreeEx(crate::handles::CURRENT_PROCESS, p, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn section_view_generation_and_atomic_unmap_reject_stale_and_foreign_views() {
        unsafe {
            let raw = libc::mmap(
                NULL,
                PAGE,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(raw, libc::MAP_FAILED);
            let base = raw as usize;

            let (gen1, rounded1) = register_section_view(base, PAGE, PAGE_READONLY, true).unwrap();
            assert_eq!(rounded1, PAGE);
            assert!(gen1 != 0 && gen1 & 1 == 0);
            assert_eq!(allocation_generation(base), Some(gen1));
            assert!(register_section_view(base, PAGE, PAGE_READONLY, true).is_none());

            assert!(section_view_readable(base, PAGE, gen1));
            assert!(!section_view_readable(base, PAGE, 0));
            assert!(!section_view_readable(base, PAGE, gen1 | 1));
            assert!(!section_view_readable(base, PAGE, gen1 + 2));
            assert!(!section_view_readable(base, PAGE * 2, gen1));

            let mut old = 0u32;
            assert_eq!(VirtualProtect(raw, PAGE, PAGE_NOACCESS, &mut old), TRUE);
            assert!(!section_view_readable(base, PAGE, gen1));
            assert_eq!(VirtualProtect(raw, PAGE, PAGE_READONLY | PAGE_GUARD, &mut old), TRUE);
            assert!(!section_view_readable(base, PAGE, gen1));
            assert_eq!(VirtualProtect(raw, PAGE, PAGE_READONLY, &mut old), TRUE);
            assert!(section_view_readable(base, PAGE, gen1));

            // Stale, zero, or odd generations must never unmap a live view.
            assert_eq!(unmap_section_view(base, PAGE, 0), Ok(None));
            assert_eq!(unmap_section_view(base, PAGE, gen1 | 1), Ok(None));
            assert_eq!(unmap_section_view(base, PAGE, gen1 + 2), Ok(None));
            assert!(section_view_readable(base, PAGE, gen1));

            // Same-address replacement with a new generation invalidates gen1.
            unregister_mapped_view(base, PAGE);
            assert!(!section_view_readable(base, PAGE, gen1));
            let (gen2, rounded2) = register_section_view(base, PAGE, PAGE_READONLY, true).unwrap();
            assert_eq!(rounded2, PAGE);
            assert!(gen2 != 0 && gen2 & 1 == 0 && gen2 != gen1);
            assert!(!section_view_readable(base, PAGE, gen1));
            assert!(section_view_readable(base, PAGE, gen2));
            assert_eq!(unmap_section_view(base, PAGE, gen1), Ok(None));
            assert!(section_view_readable(base, PAGE, gen2));

            // Atomic unmap removes both the host mapping and VM records together.
            assert_eq!(unmap_section_view(base, PAGE, gen2), Ok(Some((PAGE, false))));
            assert_eq!(unmap_section_view(base, PAGE, gen2), Ok(None));
            assert!(!section_view_readable(base, PAGE, gen2));
            assert!(vm_lock().alloc_containing(base).is_none());
            assert!(accessible_host_end(base, false).is_none());

            // Non-pagefile mapped views must not match section_view_readable.
            let file_raw = libc::mmap(
                NULL,
                PAGE,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(file_raw, libc::MAP_FAILED);
            let file_base = file_raw as usize;
            let (file_gen, _) = register_section_view(file_base, PAGE, PAGE_READONLY, false).unwrap();
            assert!(!section_view_readable(file_base, PAGE, file_gen));
            assert_eq!(unmap_section_view(file_base, PAGE, file_gen), Ok(Some((PAGE, false))));

            // Kernel-owned ReadOnlyBatchView carries an odd generation and is immune.
            let batch = ReadOnlyBatchView::new(|_| vec![1, 2, 3, 4]).unwrap();
            let batch_base = batch.base();
            let batch_gen = allocation_generation(batch_base).unwrap();
            assert_eq!(batch_gen & 1, 1);
            assert!(!section_view_readable(batch_base, PAGE, batch_gen));
            assert_eq!(unmap_section_view(batch_base, PAGE, batch_gen), Ok(None));
            assert_eq!(allocation_generation(batch_base), Some(batch_gen));
            drop(batch);
        }
    }
}
